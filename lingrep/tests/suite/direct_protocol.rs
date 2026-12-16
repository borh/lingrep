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

use std::io::{BufRead, BufReader, Cursor, Read, Write as _};
use std::path::Path;
use std::process::{Child, Output, Stdio};

use lingrep::direct_source::{
    BoundedRecordError, BoundedRecordReader, HashingReader, OrderedInventoryObservation,
    StdinReader, matched_orth_tokens, matched_surface, project_context, source_from_events,
    validate_ordered_inventory,
};
use lingrep::protocol::validate_query_jsonl;
use lingrep_core::corpus::{AdmittedCorpusEvent, AdmittedSentence, DocumentId, SentenceId};
use lingrep_core::execution::{
    ExecutionError, ExecutionLimits as MatcherLimits, SentenceBatchSource, SentenceLocation,
};
use lingrep_core::testing::MiniDictionary;
use lingrep_core::testing::token;
use lingrep_core::token_match::TokenInfo;
use lingrep_corpus::SourceObservation;
use serde_json::Value;
use tempfile::TempDir;
use unicode_width::UnicodeWidthStr as _;

use crate::support::{event_types, lingrep, lingrep_std, lingrep_without_dictionary, parse_jsonl};

fn orths(tokens: &[TokenInfo]) -> Vec<&str> {
    tokens.iter().map(|token| token.orth().unwrap()).collect()
}

fn assert_post_run_diagnostic(output: &Output, code: &str, stage: &str) -> Value {
    let events = parse_jsonl(&output.stdout);
    let diagnostic = parse_jsonl(&output.stderr);
    assert_eq!(
        diagnostic.len(),
        1,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(diagnostic[0]["data"]["code"], code);
    assert_eq!(diagnostic[0]["data"]["stage"], stage);
    assert_eq!(
        diagnostic[0]["data"]["run_id"],
        events
            .iter()
            .find(|event| event["type"] == "run")
            .expect("post-run failure emitted run")["data"]["run_id"]
    );
    diagnostic.into_iter().next().unwrap()
}

fn run_direct(root: &std::path::Path, extra: &[&str]) -> Output {
    run_direct_with_pattern(root, "[].", extra)
}

fn run_direct_with_pattern(root: &std::path::Path, pattern: &str, extra: &[&str]) -> Output {
    let dictionary = MiniDictionary::new();
    let mut command = lingrep();
    if !extra.contains(&"--tsv") {
        command.arg("--json");
    }
    command
        .arg("matches")
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg("--pattern")
        .arg(pattern);
    command.args(extra).arg(root).output().unwrap()
}

fn run_human_with_pattern(root: &std::path::Path, pattern: &str, extra: &[&str]) -> Output {
    let dictionary = MiniDictionary::new();
    let mut command = lingrep();
    command
        .arg("matches")
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg("--pattern")
        .arg(pattern);
    command.args(extra).arg(root).output().unwrap()
}

fn delimiter_free_line(bytes: usize) -> String {
    let mut line = "関".repeat(bytes / "関".len());
    line.push_str(&"x".repeat(bytes % "関".len()));
    assert_eq!(line.len(), bytes);
    line
}

fn match_events(output: &Output) -> Vec<Value> {
    parse_jsonl(&output.stdout)
        .into_iter()
        .filter(|event| event["type"] == "match")
        .collect()
}

fn run_event(output: &Output) -> Value {
    parse_jsonl(&output.stdout)
        .into_iter()
        .find(|event| event["type"] == "run")
        .expect("every run publishes a run record")
}

#[test]
fn char_offsets_address_the_sentence_text_and_the_run_declares_them() {
    const SENTENCE: &str = "小鳥の背中はまぶしく白い。";
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("ja_gsd-ud-test.conllu");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ud-ja-authored.conllu"),
        &input,
    )
    .unwrap();
    let artifact = directory.path().join("ja-gsd.lingcorpus");
    let pattern = "pattern nominal := (?<n> [upos=NOUN]) (?<c> [upos=ADP]).";

    let direct = lingrep()
        .args(["--json", "matches", "--pattern", pattern, "--limit", "all"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );
    assert_eq!(
        run_event(&direct)["data"]["char_offsets"],
        Value::Bool(true),
        "a direct CoNLL-U run derives offsets and must say so"
    );

    let text: Vec<char> = SENTENCE.chars().collect();
    let slice = |span: &Value| -> String {
        let start = span["start"].as_u64().expect("start is a number") as usize;
        let end = span["end"].as_u64().expect("end is a number") as usize;
        text[start..end].iter().collect()
    };
    let matches = match_events(&direct);
    assert!(!matches.is_empty(), "the fixture matches this pattern");
    for event in &matches {
        let data = &event["data"];
        assert_eq!(
            slice(&data["char_span"]),
            data["surface"].as_str().expect("surface is a string"),
            "the record's offsets must select the record's own text"
        );
        for capture in data["captures"].as_array().expect("captures is an array") {
            let span = &capture["char_span"];
            assert!(
                !span.is_null(),
                "a record with offsets gives every surviving capture one"
            );
            // One token each, so the capture's slice is that token's surface.
            assert!(SENTENCE.contains(&slice(span)));
        }
    }

    let built = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let prepared = lingrep()
        .args([
            "--json",
            "matches",
            "--pattern",
            pattern,
            "--limit",
            "all",
            "--corpus",
        ])
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    assert_eq!(
        run_event(&prepared)["data"]["char_offsets"],
        Value::Bool(true)
    );
    assert_eq!(match_events(&prepared), match_events(&direct));
}

#[test]
fn conllu_queries_dependencies_without_analyzer_and_prepares_the_same_tokens() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("ja_gsd-ud-test.conllu");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ud-ja-authored.conllu"),
        &input,
    )
    .unwrap();
    let artifact = directory.path().join("ja-gsd.lingcorpus");
    let pattern = "pattern root := [dep.head=0 & dep.rel=root & upos=ADJ].";

    let direct = lingrep()
        .args(["--json", "matches", "--pattern", pattern, "--limit", "all"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );
    let direct_matches = match_events(&direct);
    assert_eq!(direct_matches.len(), 1);
    assert_eq!(direct_matches[0]["data"]["surface"], "白い");

    let built = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let prepared = lingrep()
        .args([
            "--json",
            "matches",
            "--pattern",
            pattern,
            "--limit",
            "all",
            "--corpus",
        ])
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    assert_eq!(match_events(&prepared), direct_matches);

    let summarized = lingrep()
        .args(["--json", "summarize", "--pattern", pattern, "--top", "all"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        summarized.status.success(),
        "{}",
        String::from_utf8_lossy(&summarized.stderr)
    );
    let summaries = parse_jsonl(&summarized.stdout)
        .into_iter()
        .filter(|event| event["type"] == "summary")
        .collect::<Vec<_>>();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0]["data"]["count"], 1);
}

#[cfg(feature = "bench-instrumentation")]
#[test]
fn instrumentation_shares_the_graph_index_and_counts_candidate_work() {
    let directory = TempDir::new().unwrap();
    let report = directory.path().join("graph.json");
    let patterns = r"
        key: [$h.lemma]
        pattern pair := h:[] []* d:[] where $h -[case]-> $d.
        pattern dual := h:[] []* d:[] where $h -[case]-> $d.
        pattern bounded := h:[] []{0,2} d:[upos=ADP] where $h -[case]-> $d.
    ";
    let output = lingrep()
        .env("LINGREP_PIPELINE_WORK", &report)
        .args(["matches", "--json", "--limit", "all", "--pattern", patterns])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ud-ja-authored.conllu"))
        .output()
        .unwrap();
    crate::support::assert_success(&output);
    assert_eq!(match_events(&output).len(), 6);
    let work: Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
    assert_eq!(work["prepared_projected_columns"], 0);
    assert_eq!(work["graph_indexes_built"], 1);
    assert!(work["graph_adjacency_lookups"].as_u64().unwrap() > 0);
    assert!(work["candidate_copies"].as_u64().unwrap() > 0);
    assert!(work["candidate_slots_copied"].as_u64().unwrap() > 0);
    assert_eq!(work["captures_materialized"], 12);
    assert_eq!(work["policy_components_cloned"], 12);
    assert_eq!(work["policy_matches_cloned"], 6);
}

#[cfg(feature = "bench-instrumentation")]
#[test]
fn instrumentation_distinguishes_owned_summary_and_borrowed_json_evidence() {
    let directory = TempDir::new().unwrap();
    let artifact = directory.path().join("tokens.lingcorpus");
    tokio::runtime::Runtime::new().unwrap().block_on(
        crate::support::build_single_sentence_artifact(&artifact, "x", &[token("x")]),
    );
    let patterns = r"
        key: [text]
        pattern one := [text=x].
        pattern two := [text=x].
        pattern three := [text=x].
    ";
    let run = |command, workers, report: &Path| {
        lingrep_without_dictionary()
            .env("LINGREP_PIPELINE_WORK", report)
            .args([command, "--json"])
            .args(["--workers", workers, "--pattern", patterns, "--corpus"])
            .arg(&artifact)
            .args(if command == "matches" {
                &["--limit", "all"][..]
            } else {
                &[]
            })
            .output()
            .unwrap()
    };
    for workers in ["1", "2"] {
        for command in ["matches", "summarize"] {
            let report = directory.path().join(format!("{command}-{workers}.json"));
            let output = run(command, workers, &report);
            crate::support::assert_success(&output);
            validate_query_jsonl(&output.stdout).unwrap();
            let work: Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
            assert!(work["prepared_projected_columns"].as_u64().unwrap() > 0);
            assert_eq!(work["prepared_strings_materialized"], 1);
            assert_eq!(work["prepared_string_bytes"], 1);
            if command == "matches" {
                assert_eq!(match_events(&output).len(), 3);
                assert_eq!(work["policy_matches_cloned"], 3);
                assert_eq!(work["policy_matches_moved"], 0);
                assert_eq!(work["json_tokens_encoded"], 1);
                assert_eq!(work["json_tokens_reused"], 2);
            } else {
                assert_eq!(work["policy_matches_moved"], 3);
                assert_eq!(work["policy_matches_cloned"], 0);
                assert_eq!(work["json_tokens_encoded"], 0);
            }
        }
    }
    let existing = directory.path().join("existing.json");
    std::fs::write(&existing, b"keep").unwrap();
    let output = run("matches", "1", &existing);
    assert!(!output.status.success());
    assert_eq!(std::fs::read(existing).unwrap(), b"keep");
    assert_eq!(
        parse_jsonl(&output.stderr).last().unwrap()["data"]["code"],
        "io"
    );
}

#[test]
fn object_counts_and_summary_keys_survive_batch_and_storage_boundaries() {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    let directory = TempDir::new().unwrap();
    let input = directory.path().join("objects.conllu");
    let artifact = directory.path().join("objects.lingcorpus");
    let mut corpus = String::new();
    let mut expected = Vec::new();
    let mut totals = BTreeMap::new();
    let numbers = ["_", "Number=Sing", "Number=Plur", "Number=Plur,Sing"];
    for ordinal in 0..500 {
        let number = numbers[ordinal % numbers.len()];
        let lemma = if ordinal % 3 == 0 { "本" } else { "猫" };
        writeln!(corpus, "# sent_id = {ordinal}").unwrap();
        writeln!(corpus, "1\tv\tv\tVERB\t_\t_\t0\troot\t0:root\t_").unwrap();
        writeln!(
            corpus,
            "2\t{lemma}\t{lemma}\tNOUN\t_\t{number}\t1\tobj\t1:obj\t_"
        )
        .unwrap();
        let mut count = 0;
        let mut id = 3;
        let mut choices = ordinal / numbers.len();
        for _ in 0..3 {
            let choice = choices % 5;
            choices /= 5;
            let (word, head, rel) = match choice {
                0 => continue,
                1 => {
                    count += 1;
                    ("を", 2, "case")
                }
                2 => ("が", 2, "case"),
                3 => ("を", 2, "mark"),
                _ => ("を", 1, "case"),
            };
            writeln!(
                corpus,
                "{id}\t{word}\t{word}\tADP\t_\t_\t{head}\t{rel}\t{head}:{rel}\t_"
            )
            .unwrap();
            id += 1;
        }
        corpus.push('\n');
        if number.contains("Plur") {
            let key = (lemma.to_string(), count.to_string());
            *totals.entry(key.clone()).or_insert(0u64) += 1;
            expected.push((ordinal as u64, key));
        }
    }
    std::fs::write(&input, corpus).unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .assert()
        .success();
    let key = |fields: &Value| {
        (
            fields[0]["value"].as_str().unwrap().to_owned(),
            fields[1]["value"].as_str().unwrap().to_owned(),
        )
    };
    for layer in ["", "enhanced "] {
        let pattern = format!(
            "key: [$n.lemma, $k]\nobjects := v:[upos=VERB] where $v -[{layer}obj]-> n:[feat.Number has Plur], count($n -[case]-> [text=を]) as $k."
        );
        let run = |command: &str, prepared: bool| {
            let mut cli = lingrep();
            cli.args(["--json", command, "--pattern", &pattern]);
            cli.args([
                if command == "matches" {
                    "--limit"
                } else {
                    "--top"
                },
                "all",
            ]);
            if prepared {
                cli.args(["--workers", "3", "--batch-sentences", "17", "--corpus"])
                    .arg(&artifact);
            } else {
                cli.args(["--workers", "1", "--batch-sentences", "257"])
                    .arg(&input);
            }
            let output = cli.assert().success();
            let bytes = &output.get_output().stdout;
            validate_query_jsonl(bytes).unwrap();
            parse_jsonl(bytes)
                .into_iter()
                .filter(|e| e["type"] == "match" || e["type"] == "summary")
                .map(|e| e["data"].clone())
                .collect::<Vec<_>>()
        };
        let matches = run("matches", false);
        assert_eq!(matches, run("matches", true));
        let keys = matches
            .iter()
            .map(|m| {
                (
                    m["corpus_sentence_ordinal"].as_u64().unwrap(),
                    key(&m["key"]),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(keys, expected);
        let summaries = run("summarize", false);
        assert_eq!(summaries, run("summarize", true));
        assert_eq!(summaries.len(), totals.len());
        let actual = summaries
            .iter()
            .map(|row| (key(&row["group"]["fields"]), row["count"].as_u64().unwrap()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(actual, totals);
    }
}

#[test]
fn enhanced_graph_assignments_are_identical_direct_and_prepared() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("enhanced.conllu");
    std::fs::write(
        &input,
        concat!(
            "# sent_id = enhanced-1\n",
            "# text = They do\n",
            "1\tThey\tthey\tPRON\tPRP\t_\t2\tnsubj\t2:nsubj|2.1:nsubj\t_\n",
            "2\tdo\tdo\tVERB\tVBP\t_\t0\troot\t0:root\t_\n",
            "2.1\tdid\tdo\tVERB\tVBD\t_\t_\t_\t0:root\t_\n\n",
        ),
    )
    .unwrap();
    let artifact = directory.path().join("enhanced.lingcorpus");
    let pattern = concat!(
        "key: [$predicate.node.id, $role.rel, $argument.lemma]\n",
        "pattern elided := (?<argument> [upos=PRON]) ",
        "where (?<predicate> [node.kind=empty]) ",
        "-[enhanced nsubj as $role]-> $argument.\n",
    );

    let direct = lingrep()
        .args(["--json", "matches", "--pattern", pattern, "--limit", "all"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );

    let built = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let prepared = lingrep()
        .args([
            "--json",
            "matches",
            "--pattern",
            pattern,
            "--limit",
            "all",
            "--corpus",
        ])
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );

    let direct_matches = match_events(&direct);
    assert_eq!(match_events(&prepared), direct_matches);
    assert_eq!(direct_matches.len(), 1);
    let data = &direct_matches[0]["data"];
    assert_eq!(data["surface"], "They");
    assert_eq!(data["graph_bindings"][0]["name"], "predicate");
    assert_eq!(data["graph_bindings"][0]["node"]["node_kind"], "empty");
    assert_eq!(data["graph_bindings"][0]["node"]["boundary"], 2);
    assert_eq!(data["graph_bindings"][0]["node"]["subindex"], 1);
    assert_eq!(data["graph_bindings"][1]["name"], "role");
    assert_eq!(data["graph_bindings"][1]["relation"], "nsubj");
    assert_eq!(data["key"][0]["value"], "2.1");
}

#[test]
fn joint_interpretations_survive_preparation_and_count_as_one_match() {
    let dir = TempDir::new().unwrap();
    let input = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ud-ja-authored.conllu");
    let artifact = dir.path().join("ja-gsd.lingcorpus");
    let catalog = r#"
        interpret $particle as link {reading: "case"}
        interpret $genitive as link {reading: "genitive"}
        classify by link
        linker := ((?<particle> [text=の]) | (?<genitive> [lemma=の])).
        plain := [text=の].
    "#;
    let path = dir.path().join("roles.lx");
    std::fs::write(&path, catalog).unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .assert()
        .success();
    let run = |command, prepared| {
        let mut cli = lingrep();
        cli.args(["--json", command, "--patterns"]).arg(&path);
        if prepared {
            cli.arg("--corpus").arg(&artifact);
        } else {
            cli.arg(&input);
        }
        cli.assert().success().get_output().clone()
    };
    let direct = run("matches", false);
    validate_query_jsonl(&direct.stdout).unwrap();
    let matches = match_events(&direct);
    assert_eq!(matches, match_events(&run("matches", true)));
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0]["data"]["pattern"], "linker");
    let expected = ["case", "genitive"].map(|reading| {
        serde_json::json!({
            "roles": [{"role": "link", "start": 1, "end": 2, "labels": {"reading": reading}}],
            "classification": {"reading": [reading]}
        })
    });
    assert_eq!(
        matches[0]["data"]["interpretations"],
        serde_json::json!(expected)
    );
    assert_eq!(matches[1]["data"]["pattern"], "plain");
    assert!(matches[1]["data"].get("interpretations").is_none());
    let summary = parse_jsonl(&run("summarize", true).stdout);
    let counts = summary
        .iter()
        .filter(|e| e["type"] == "summary")
        .map(|e| &e["data"]["count"])
        .collect::<Vec<_>>();
    assert_eq!(counts, [&Value::from(1), &Value::from(1)]);
}

#[test]
fn where_clause_catalog_runs_direct_and_prepared_identically() {
    // The tracked exemplar catalog over the pinned GSD sentence
    // 小鳥の背中はまぶしく白い。
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("ja_gsd-ud-test.conllu");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ud-ja-authored.conllu"),
        &input,
    )
    .unwrap();
    let catalog = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("patterns/dependency-structure/basic-dependencies.lx");
    let artifact = directory.path().join("ja-gsd.lingcorpus");

    let direct = lingrep()
        .args(["--json", "matches", "--limit", "all", "--patterns"])
        .arg(&catalog)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );
    let direct_matches = match_events(&direct);
    let summary: Vec<(String, String)> = direct_matches
        .iter()
        .map(|event| {
            (
                event["data"]["pattern"].as_str().unwrap().to_owned(),
                event["data"]["surface"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("case_marked_nominal", "小鳥の"),
            ("genitive_modifier", "小鳥の背中"),
            ("case_marked_nominal", "背中は"),
            ("adjectival_predicate_subject", "背中はまぶしく白い"),
        ]
        .map(|(pattern, surface)| (pattern.to_owned(), surface.to_owned())),
        "the edge-constrained witnesses, in canonical (start, end, pattern) order"
    );

    let built = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let prepared = lingrep()
        .args(["--json", "matches", "--limit", "all", "--patterns"])
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    assert_eq!(match_events(&prepared), direct_matches);
}

#[test]
fn conllu_sentence_identity_scopes_direct_and_prepared_identically() {
    // Three sentences over two `# newdoc` documents, each with a `# sent_id`:
    // `--where 'sent_id = …'` selects one cited sentence at sentence grain,
    // and `--where 'newdoc_id = …'` selects one document as ordinary document
    // metadata. Both paths must publish the same sentences for each clause.
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("identity.conllu");
    let sentence = |sent_id: &str, noun: &str, comments: &str| {
        format!(
            "{comments}# sent_id = {sent_id}\n# text = {noun}がいる。\n\
             1\t{noun}\t{noun}\tNOUN\t名詞\t_\t3\tnsubj\t_\tSpaceAfter=No\n\
             2\tが\tが\tADP\t助詞\t_\t1\tcase\t_\tSpaceAfter=No\n\
             3\tいる\tいる\tVERB\t動詞\t_\t0\troot\t_\tSpaceAfter=No\n\
             4\t。\t。\tPUNCT\t補助記号\t_\t3\tpunct\t_\tSpaceAfter=No\n\n"
        )
    };
    std::fs::write(
        &input,
        [
            sentence("s1", "猫", "# newdoc id = doc-1\n"),
            sentence("s2", "犬", ""),
            sentence("s3", "鳥", "# newdoc id = doc-2\n"),
        ]
        .concat(),
    )
    .unwrap();
    let artifact = directory.path().join("identity.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );

    let pattern = "pattern noun := [upos=NOUN].";
    let surfaces = |output: &Output| {
        match_events(output)
            .iter()
            .map(|event| event["data"]["surface"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    for (clause, expected) in [
        ("@sentence.sent_id = s2", vec!["犬"]),
        ("@sentence.sent_id in {s1, s3}", vec!["猫", "鳥"]),
        ("@document.newdoc_id = doc-2", vec!["鳥"]),
        (
            "@document.newdoc_id = doc-1 & @sentence.sent_id = s2",
            vec!["犬"],
        ),
    ] {
        let direct = lingrep()
            .args([
                "--json",
                "matches",
                "--pattern",
                pattern,
                "--limit",
                "all",
                "--where",
                clause,
            ])
            .arg(&input)
            .output()
            .unwrap();
        assert!(
            direct.status.success(),
            "`{clause}` direct: {}",
            String::from_utf8_lossy(&direct.stderr)
        );
        assert_eq!(surfaces(&direct), expected, "`{clause}` direct");

        let prepared = lingrep()
            .args([
                "--json",
                "matches",
                "--pattern",
                pattern,
                "--limit",
                "all",
                "--where",
                clause,
                "--corpus",
            ])
            .arg(&artifact)
            .output()
            .unwrap();
        assert!(
            prepared.status.success(),
            "`{clause}` prepared: {}",
            String::from_utf8_lossy(&prepared.stderr)
        );
        assert_eq!(surfaces(&prepared), expected, "`{clause}` prepared");
    }
}

#[test]
fn conllu_treebank_directory_is_discovered_recursively_for_direct_and_prepared_queries() {
    let directory = TempDir::new().unwrap();
    let treebank = directory.path().join("UD_Japanese-GSD");
    std::fs::create_dir_all(treebank.join("split")).unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ud-ja-authored.conllu");
    std::fs::copy(&fixture, treebank.join("ja_gsd-ud-dev.conllu")).unwrap();
    std::fs::copy(&fixture, treebank.join("split/ja_gsd-ud-test.CONLLU")).unwrap();
    std::fs::write(treebank.join("README.md"), "not a CoNLL-U document").unwrap();
    let artifact = directory.path().join("ja-gsd.lingcorpus");
    let pattern = "pattern root := [dep.head=0 & dep.rel=root & upos=ADJ].";

    let direct = lingrep()
        .args([
            "--json",
            "matches",
            "--input-format",
            "conllu",
            "--pattern",
            pattern,
            "--limit",
            "all",
        ])
        .arg(&treebank)
        .output()
        .unwrap();
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );
    let direct_matches = match_events(&direct);
    assert_eq!(direct_matches.len(), 2);
    assert_eq!(
        direct_matches[0]["data"]["source_name"],
        "ja_gsd-ud-dev.conllu"
    );
    assert_eq!(
        direct_matches[1]["data"]["source_name"],
        "split/ja_gsd-ud-test.CONLLU"
    );

    let built = lingrep()
        .args(["corpus", "build", "--input-format", "conllu", "--output"])
        .arg(&artifact)
        .arg(&treebank)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let prepared = lingrep()
        .args([
            "--json",
            "matches",
            "--pattern",
            pattern,
            "--limit",
            "all",
            "--corpus",
        ])
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    assert_eq!(match_events(&prepared), direct_matches);
}

/// With a catalog that references an attribute which the corpus's token schema
/// does not carry, the run completes, publishes zero matches, and writes a
/// warning to stderr, as a diagnostic record under `--json` on both execution
/// paths.
#[test]
fn an_unavailable_attribute_produces_a_warning_and_the_run_completes() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("sample.conllu");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ud-ja-authored.conllu"),
        &input,
    )
    .unwrap();
    let pattern = "pattern p := [unidic.pos1=名詞].";

    let assert_warned_zero_match_run = |output: &Output| {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let diagnostics = parse_jsonl(&output.stderr);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        let warning = &diagnostics[0]["data"];
        assert_eq!(warning["code"], "attribute_unavailable");
        assert_eq!(warning["severity"], "warning");
        let message = warning["message"].as_str().unwrap();
        assert!(
            message.contains("`unidic.pos1` is referenced by `p` (inline.lx:1)"),
            "{message}"
        );
        assert!(message.contains("(pretokenized syntax)"), "{message}");
        assert_eq!(match_events(output).len(), 0);
    };

    let human = lingrep()
        .args(["matches", "--pattern", pattern])
        .arg(&input)
        .output()
        .unwrap();
    assert!(human.status.success());
    assert!(
        String::from_utf8_lossy(&human.stderr)
            .starts_with("warning[attribute_unavailable]: `unidic.pos1` is referenced by `p`"),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );

    let direct = lingrep()
        .args(["--json", "matches", "--pattern", pattern, "--limit", "all"])
        .arg(&input)
        .output()
        .unwrap();
    assert_warned_zero_match_run(&direct);

    let artifact = directory.path().join("sample.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let prepared = lingrep()
        .args([
            "--json",
            "matches",
            "--pattern",
            pattern,
            "--limit",
            "all",
            "--corpus",
        ])
        .arg(&artifact)
        .output()
        .unwrap();
    assert_warned_zero_match_run(&prepared);
}

#[test]
fn a_where_catalog_on_a_morphology_corpus_is_refused_as_invalid_invocation() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("input.txt");
    std::fs::write(&input, "猫が走る。\n").unwrap();

    let output = run_direct_with_pattern(
        &input,
        "pattern p := (?<s> [text=猫]) (?<v> [text=走る]) where $v -[nsubj]-> $s.",
        &[],
    );

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cannot bind to this corpus's token schema (vibrato morphology)"),
        "{stderr}"
    );
    assert!(stderr.contains("dep.head, dep.rel"), "{stderr}");
    assert!(
        !stderr.contains("source failed before sentence"),
        "the refusal must not be framed as a read failure: {stderr}"
    );
}

#[test]
#[ignore = "requires the fixed Sudachi core dictionary and resources"]
fn sudachi_portable_catalog_publishes_nonzero_context_without_unidic_fields() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("input.txt");
    std::fs::write(&input, "猫が走る。\n").unwrap();
    let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let output = lingrep()
        .arg("--json")
        .arg("matches")
        .arg("--analyzer")
        .arg("sudachi")
        .arg("--sudachi-dict")
        .arg(std::env::var_os("LINGREP_SUDACHI_DICT_CORE").unwrap())
        .arg("--sudachi-resources")
        .arg(std::env::var_os("LINGREP_SUDACHI_RESOURCES").unwrap())
        .arg("--sudachi-split")
        .arg("c")
        .arg("--profile")
        .arg("morphology")
        .arg("--patterns")
        .arg(repository.join("patterns/lexicon/content-words.lx"))
        .arg("--context")
        .arg("1")
        .arg("--progress")
        .arg("never")
        .arg(&input)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let matches = match_events(&output);
    assert_eq!(matches.len(), 2);
    assert_eq!(
        matches[0]["data"]["right_context"][0]["attributes"]["text"],
        "が"
    );
    assert_eq!(
        matches[1]["data"]["left_context"][0]["attributes"]["text"],
        "が"
    );
}

/// A Sudachi artifact is queryable, and its records are the direct run's.
///
/// The end-to-end half of `AnalysisBinding`. A unit test can pin the
/// executor's contract, but not that the CLI hands it the artifact's schema
/// rather than a constant — which is the mistake that shipped: `corpus build
/// --analyzer sudachi` published a well-formed artifact that every read of
/// failed with `bound lingrep patterns schema does not match the analyzer schema`, because
/// a prepared run with no analyzer session assumed Vibrato's.
///
/// It also asserts stderr is silent. The `featurization_policy_mismatch`
/// notice compared every artifact against one global schema — Vibrato's — so
/// a Sudachi artifact this build had just written was reported as stale and
/// told to rebuild, which would have produced the identical artifact.
#[test]
#[ignore = "requires the fixed Sudachi core dictionary and resources"]
fn a_sudachi_artifact_is_queryable_and_agrees_with_the_direct_run() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("input.txt");
    std::fs::write(&input, "猫が走る。\n国立国語研究所で研究をしている。\n").unwrap();
    let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let catalog = repository.join("patterns/lexicon/content-words.lx");
    let sudachi = |mut command: assert_cmd::Command| {
        command
            .arg("--analyzer")
            .arg("sudachi")
            .arg("--sudachi-dict")
            .arg(std::env::var_os("LINGREP_SUDACHI_DICT_CORE").unwrap())
            .arg("--sudachi-resources")
            .arg(std::env::var_os("LINGREP_SUDACHI_RESOURCES").unwrap())
            .arg("--sudachi-split")
            .arg("c")
            .arg("--progress")
            .arg("never")
            .output()
            .unwrap()
    };

    let artifact = directory.path().join("sudachi.lingcorpus");
    let mut build = lingrep();
    build
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input);
    let built = sudachi(build);
    assert!(
        built.status.success(),
        "corpus build --analyzer sudachi failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );

    let mut direct = lingrep();
    direct
        .args(["--json", "matches", "--patterns"])
        .arg(&catalog)
        .args(["--limit", "all"])
        .arg(&input);
    let direct = sudachi(direct);
    let mut prepared = lingrep();
    prepared
        .args(["--json", "matches", "--patterns"])
        .arg(&catalog)
        .args(["--limit", "all", "--progress", "never", "--corpus"])
        .arg(&artifact);
    let prepared = prepared.output().unwrap();

    for (label, output) in [("direct", &direct), ("prepared", &prepared)] {
        assert!(
            output.status.success(),
            "the {label} run failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let direct_matches = match_events(&direct);
    assert!(
        !direct_matches.is_empty(),
        "the fixture must produce matches"
    );
    assert_eq!(
        match_events(&prepared),
        direct_matches,
        "a prepared Sudachi run must publish exactly what the direct run does"
    );
    let stderr = String::from_utf8_lossy(&prepared.stderr);
    assert!(
        !stderr.contains("featurization_policy_mismatch"),
        "an artifact this build just wrote must draw no rebuild notice, got {stderr}"
    );
}

#[test]
fn markdown_matches_reports_two_omissions_after_publishing_later_evidence() {
    let directory = TempDir::new().unwrap();
    let root = directory.path().join("corpus");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        root.join("a.md"),
        format!("猫。\n{}\n", delimiter_free_line(187_965)),
    )
    .unwrap();
    std::fs::write(
        root.join("b.md"),
        format!("{}\n犬。\n", delimiter_free_line(187_560)),
    )
    .unwrap();

    let output = run_direct_with_pattern(
        &root,
        "[text in {猫, 犬}].",
        &["--max-sentence-bytes", "65536"],
    );

    assert_eq!(output.status.code(), Some(1));
    let matches = match_events(&output);
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0]["data"]["corpus_sentence_ordinal"], 0);
    assert_eq!(matches[1]["data"]["corpus_sentence_ordinal"], 3);
    assert!(
        !parse_jsonl(&output.stdout)
            .iter()
            .any(|event| event["type"] == "complete")
    );
    let diagnostic = assert_post_run_diagnostic(&output, "oversized_sentences_skipped", "input");
    assert_eq!(diagnostic["data"]["location"]["source_name"], "a.md");
    assert_eq!(diagnostic["data"]["location"]["corpus_sentence_ordinal"], 1);
    assert!(
        diagnostic["data"]["message"]
            .as_str()
            .unwrap()
            .contains("Skipped 2 oversized sentences")
    );
}

#[test]
fn human_and_tsv_publish_later_matches_before_the_degraded_exit() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("degraded.md");
    std::fs::write(&corpus, format!("{}\n猫。\n", delimiter_free_line(187_965))).unwrap();

    let human = run_human_with_pattern(
        &corpus,
        "[text=猫].",
        &[
            "--limit",
            "all",
            "--progress",
            "always",
            "--max-sentence-bytes",
            "65536",
        ],
    );
    assert_eq!(human.status.code(), Some(1));
    assert!(String::from_utf8(human.stdout).unwrap().contains('猫'));
    let human_stderr = String::from_utf8(human.stderr).unwrap();
    assert!(human_stderr.contains("matched 1 sentences, found 1 matches"));
    assert!(human_stderr.contains("Skipped 1 oversized sentence"));

    let tsv = run_direct_with_pattern(
        &corpus,
        "[text=猫].",
        &["--tsv", "--max-sentence-bytes", "65536"],
    );
    assert_eq!(tsv.status.code(), Some(1));
    assert!(String::from_utf8(tsv.stdout).unwrap().contains('猫'));
}

#[test]
fn non_markdown_matches_and_sibling_commands_keep_terminal_oversize_errors() {
    let dictionary = MiniDictionary::new();
    let directory = TempDir::new().unwrap();
    let oversized = delimiter_free_line(65_537);

    let jsonl = directory.path().join("oversized.jsonl");
    std::fs::write(
        &jsonl,
        format!(
            "{{\"sentences\":[{}]}}\n",
            serde_json::to_string(&oversized).unwrap()
        ),
    )
    .unwrap();
    let jsonl_output = run_direct(&jsonl, &["--max-sentence-bytes", "65536"]);

    let stdin_output = lingrep()
        .arg("--json")
        .arg("matches")
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg("--pattern")
        .arg("[].")
        .arg("--max-sentence-bytes")
        .arg("65536")
        .arg("-")
        .write_stdin(format!("{oversized}\n"))
        .output()
        .unwrap();

    let markdown = directory.path().join("oversized.md");
    std::fs::write(&markdown, format!("{oversized}\n")).unwrap();
    let summarize_output = lingrep()
        .arg("--json")
        .arg("summarize")
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg("--pattern")
        .arg("[].")
        .arg("--max-sentence-bytes")
        .arg("65536")
        .arg(&markdown)
        .output()
        .unwrap();

    for output in [&jsonl_output, &stdin_output, &summarize_output] {
        assert_eq!(output.status.code(), Some(1));
        let diagnostic = assert_post_run_diagnostic(output, "sentence_too_large", "input");
        assert_ne!(diagnostic["data"]["code"], "oversized_sentences_skipped");
    }
}

#[test]
fn scoped_out_markdown_oversize_is_not_an_omission() {
    let directory = TempDir::new().unwrap();
    let document_root = directory.path().join("documents");
    std::fs::create_dir(&document_root).unwrap();
    std::fs::write(
        document_root.join("a.md"),
        format!("---\nyear: 2000\n---\n{}\n", delimiter_free_line(187_965)),
    )
    .unwrap();
    std::fs::write(document_root.join("b.md"), "---\nyear: 2020\n---\n猫。\n").unwrap();
    let document = run_direct(
        &document_root,
        &[
            "--where",
            "@document.year >= 2010",
            "--max-sentence-bytes",
            "65536",
        ],
    );
    assert!(
        document.status.success(),
        "{}",
        String::from_utf8_lossy(&document.stderr)
    );

    let section = directory.path().join("sections.md");
    std::fs::write(
        &section,
        format!(
            "## Hidden {{.hidden}}\n{}\n## Methods {{.methods}}\n猫。\n",
            delimiter_free_line(187_965)
        ),
    )
    .unwrap();
    let section = run_direct(
        &section,
        &[
            "--where",
            "@section = methods",
            "--max-sentence-bytes",
            "65536",
        ],
    );
    assert!(
        section.status.success(),
        "{}",
        String::from_utf8_lossy(&section.stderr)
    );
}

#[test]
fn result_limit_distinguishes_unread_and_observed_omissions() {
    let directory = TempDir::new().unwrap();
    let unread = directory.path().join("unread.md");
    std::fs::write(&unread, format!("猫。\n{}\n", delimiter_free_line(187_965))).unwrap();
    let unread = run_direct_with_pattern(
        &unread,
        "[text=猫].",
        &[
            "--limit",
            "1",
            "--batch-sentences",
            "1",
            "--max-sentence-bytes",
            "65536",
        ],
    );
    assert!(
        unread.status.success(),
        "{}",
        String::from_utf8_lossy(&unread.stderr)
    );
    let unread_events = parse_jsonl(&unread.stdout);
    let complete = unread_events
        .iter()
        .find(|event| event["type"] == "complete")
        .unwrap();
    assert_eq!(complete["data"]["coverage"], "prefix");

    let observed = directory.path().join("observed.md");
    std::fs::write(
        &observed,
        format!("{}\n猫。\n", delimiter_free_line(187_965)),
    )
    .unwrap();
    let observed = run_direct_with_pattern(
        &observed,
        "[text=猫].",
        &[
            "--limit",
            "1",
            "--batch-sentences",
            "1",
            "--max-sentence-bytes",
            "65536",
        ],
    );
    assert_eq!(observed.status.code(), Some(1));
    assert_eq!(match_events(&observed).len(), 1);
    assert!(
        !parse_jsonl(&observed.stdout)
            .iter()
            .any(|event| event["type"] == "complete")
    );
    assert_post_run_diagnostic(&observed, "oversized_sentences_skipped", "input");
}

fn run_omission_capacity(count: usize) -> Output {
    let directory = TempDir::new().unwrap();
    let root = directory.path().join("corpus");
    std::fs::create_dir(&root).unwrap();
    let line = delimiter_free_line(65_537);
    for ordinal in 0..count {
        std::fs::write(root.join(format!("{ordinal:04}.md")), format!("{line}\n")).unwrap();
    }
    run_direct_with_pattern(&root, "[text=猫].", &["--max-sentence-bytes", "65536"])
}

#[test]
#[ignore = "capacity control run explicitly for recovery evidence"]
fn one_markdown_omission_capacity_control() {
    let output = run_omission_capacity(1);
    assert_eq!(output.status.code(), Some(1));
    let diagnostic = assert_post_run_diagnostic(&output, "oversized_sentences_skipped", "input");
    assert!(
        diagnostic["data"]["message"]
            .as_str()
            .unwrap()
            .contains("Skipped 1 oversized sentence")
    );
}

#[test]
#[ignore = "capacity stress run explicitly for recovery evidence"]
fn one_thousand_markdown_omissions_retain_one_sample() {
    let output = run_omission_capacity(1_000);
    assert_eq!(output.status.code(), Some(1));
    let diagnostic = assert_post_run_diagnostic(&output, "oversized_sentences_skipped", "input");
    assert!(
        diagnostic["data"]["message"]
            .as_str()
            .unwrap()
            .contains("Skipped 1000 oversized sentences")
    );
    assert_eq!(diagnostic["data"]["location"]["source_name"], "0000.md");
}

#[test]
fn human_conllu_matches_preserve_word_spacing_direct_and_prepared() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("spaced.conllu");
    std::fs::write(&input, "# text = it was done yesterday.\n1\tit\tit\tPRON\tPRP\t_\t3\tnsubj\t_\t_\n2\twas\tbe\tAUX\tVBD\t_\t3\taux\t_\t_\n3\tdone\tdo\tVERB\tVBN\t_\t0\troot\t_\t_\n4\tyesterday\tyesterday\tNOUN\tNN\t_\t3\tobl\t_\tSpaceAfter=No\n5\t.\t.\tPUNCT\t.\t_\t3\tpunct\t_\tSpaceAfter=No\n\n").unwrap();
    let without_offsets = directory.path().join("without-offsets.conllu");
    std::fs::write(
        &without_offsets,
        std::fs::read_to_string(&input).unwrap().replace(
            "# text = it was done yesterday.",
            "# text = inconsistent source text",
        ),
    )
    .unwrap();
    for input in [&input, &without_offsets] {
        let artifact = directory.path().join(format!(
            "{}.lingcorpus",
            input.file_stem().unwrap().to_str().unwrap()
        ));
        let build = lingrep()
            .args(["corpus", "build", "--output"])
            .arg(&artifact)
            .arg(input)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        for source in [input, &artifact] {
            for (pattern, context, expected) in [
                ("[upos=VERB].", "5", "it was ⟦done⟧ yesterday.\n"),
                ("[upos=VERB].", "1", "was ⟦done⟧ yesterday\n"),
                ("[upos=PRON] [upos=AUX].", "5", "⟦it was⟧ done yesterday.\n"),
            ] {
                let mut command = lingrep();
                command.args([
                    "matches",
                    "--pattern",
                    pattern,
                    "--context",
                    context,
                    "--color",
                    "never",
                ]);
                if source == &artifact {
                    command.arg("--corpus");
                }
                let output = command.arg(source).output().unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
            }
        }
    }
}

/// Whitespace between tokens is not a token; the concordance line shows it
/// from the tokens' source spans, over direct text and over the artifact
/// built from it.
#[test]
fn human_matches_keep_the_spaces_the_source_has_between_tokens() {
    let directory = TempDir::new().unwrap();
    let dictionary = MiniDictionary::new();
    for (name, text, pattern, expected) in [
        (
            "english",
            "I saw NHK news today\n",
            "[surface=NHK].",
            "I saw ⟦NHK⟧ news today\n",
        ),
        (
            "mixed",
            "猫 NHK news を鳥\n",
            "[surface=NHK] [].",
            "猫 ⟦NHK news⟧ を鳥\n",
        ),
        ("japanese", "猫犬を鳥\n", "[text=犬] [].", "猫 ⟦犬を⟧ 鳥\n"),
    ] {
        let input = directory.path().join(format!("{name}.txt"));
        std::fs::write(&input, text).unwrap();
        let artifact = directory.path().join(format!("{name}.lingcorpus"));
        let build = lingrep()
            .args(["corpus", "build", "--dict-path"])
            .arg(dictionary.path())
            .arg("--output")
            .arg(&artifact)
            .arg(&input)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        for source in [&input, &artifact] {
            let mut command = lingrep();
            command.args(["matches", "--color", "never", "--pattern", pattern]);
            if source == &artifact {
                command.arg("--corpus");
            } else {
                command.arg("--dict-path").arg(dictionary.path());
            }
            let output = command.arg(source).output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                expected,
                "{name} over {}",
                source.display()
            );
        }
    }
}

#[test]
fn human_matches_use_quiet_default_and_custom_morpheme_boundaries() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("one.txt");
    std::fs::write(&corpus, "私猫犬鳥。\n").unwrap();
    let pattern = "[text=猫] [text=犬].";

    let plain = run_human_with_pattern(&corpus, pattern, &["--color", "never", "--context", "1"]);
    assert!(
        plain.status.success(),
        "{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let plain = String::from_utf8(plain.stdout).unwrap();
    assert!(plain.contains("私 ⟦猫犬⟧ 鳥"), "{plain:?}");
    assert!(!plain.contains('│'));

    let separated = run_human_with_pattern(
        &corpus,
        pattern,
        &[
            "--color",
            "never",
            "--context",
            "1",
            "--morpheme-separator",
            "|",
        ],
    );
    assert!(
        separated.status.success(),
        "{}",
        String::from_utf8_lossy(&separated.stderr)
    );
    assert!(
        String::from_utf8(separated.stdout)
            .unwrap()
            .contains("⟦猫|犬⟧")
    );
}

#[test]
fn human_context_coloring_follows_depth_and_explicit_environment() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("colors.txt");
    std::fs::write(&corpus, "一二三私彼研究実験調査猫犬鳥文をがはも。\n").unwrap();
    let dictionary = MiniDictionary::new();

    let run = |context: &str,
               depth: &str,
               theme: &str,
               colorterm: Option<&str>,
               term: &str,
               colorfgbg: Option<&str>| {
        let mut command = lingrep();
        command
            .env_remove("NO_COLOR")
            .env_remove("COLORTERM")
            .env_remove("COLORFGBG")
            .env("TERM", term);
        if let Some(value) = colorterm {
            command.env("COLORTERM", value);
        }
        if let Some(value) = colorfgbg {
            command.env("COLORFGBG", value);
        }
        command
            .args(["--color", "always", "matches", "--dict-path"])
            .arg(dictionary.path())
            .args([
                "--pattern",
                "[text=猫].",
                "--context",
                context,
                "--context-color-depth",
                depth,
                "--context-color-theme",
                theme,
            ])
            .arg(&corpus)
            .output()
            .unwrap()
    };

    let truecolor = run(
        "8",
        "8",
        "dark",
        Some("truecolor"),
        "xterm-256color",
        Some("15;0"),
    );
    assert!(
        truecolor.status.success(),
        "{}",
        String::from_utf8_lossy(&truecolor.stderr)
    );
    let truecolor = String::from_utf8(truecolor.stdout).unwrap();
    let escape = |token| foreground_escape_before(&truecolor, token);
    assert_eq!(escape("調査"), "\x1b[38;2;32;208;176m");
    assert_eq!(escape("犬"), escape("調査"));
    assert_eq!(escape("実験"), "\x1b[38;2;255;255;48m");
    assert_eq!(escape("鳥"), escape("実験"));
    assert_eq!(escape("研究"), "\x1b[38;2;255;16;255m");
    assert_eq!(escape("文"), escape("研究"));
    assert_eq!(escape("彼"), "\x1b[38;2;224;192;16m");
    assert_eq!(escape("を"), escape("彼"));
    assert_eq!(escape("私"), "\x1b[38;2;144;255;224m");
    assert_eq!(escape("が"), escape("私"));
    assert_eq!(escape("三"), "\x1b[38;2;176;144;0m");
    assert_eq!(escape("は"), escape("三"));
    assert_eq!(escape("二"), escape("調査"));
    assert_eq!(escape("も"), escape("調査"));
    assert!(truecolor.contains("\x1b[1m猫"), "{truecolor:?}");
    assert!(!truecolor.contains('⟦'));
    assert!(!truecolor.contains('⟧'));

    let context_two = run(
        "2",
        "8",
        "dark",
        Some("truecolor"),
        "xterm-256color",
        Some("15;0"),
    );
    assert!(
        context_two.status.success(),
        "{}",
        String::from_utf8_lossy(&context_two.stderr)
    );
    let context_two = String::from_utf8(context_two.stdout).unwrap();
    assert_eq!(
        foreground_escape_before(&truecolor, "実験"),
        foreground_escape_before(&context_two, "実験")
    );

    let ansi256 = run("8", "8", "dark", None, "xterm-256color", Some("15;0"));
    assert!(
        ansi256.status.success(),
        "{}",
        String::from_utf8_lossy(&ansi256.stderr)
    );
    let ansi256 = String::from_utf8(ansi256.stdout).unwrap();
    for index in [43, 11, 13, 178, 122, 136] {
        assert!(
            ansi256.contains(&format!("\x1b[38;5;{index}m")),
            "{ansi256:?}"
        );
    }
    assert!(!ansi256.contains("\x1b[38;2;"), "{ansi256:?}");

    let light = run(
        "8",
        "8",
        "light",
        Some("truecolor"),
        "xterm-256color",
        Some("0;15"),
    );
    assert!(
        light.status.success(),
        "{}",
        String::from_utf8_lossy(&light.stderr)
    );
    let light = String::from_utf8(light.stdout).unwrap();
    assert!(light.contains("\x1b[38;2;160;80;144m"), "{light:?}");

    let auto = run("8", "8", "auto", Some("truecolor"), "xterm-256color", None);
    assert!(
        auto.status.success(),
        "{}",
        String::from_utf8_lossy(&auto.stderr)
    );
    let auto = String::from_utf8(auto.stdout).unwrap();
    assert!(auto.contains("\x1b[38;2;32;208;176m"), "{auto:?}");

    let depth_zero = run(
        "8",
        "0",
        "dark",
        Some("truecolor"),
        "xterm-256color",
        Some("15;0"),
    );
    assert!(
        depth_zero.status.success(),
        "{}",
        String::from_utf8_lossy(&depth_zero.stderr)
    );
    let depth_zero = String::from_utf8(depth_zero.stdout).unwrap();
    assert!(depth_zero.contains("\x1b[2m"), "{depth_zero:?}");
    assert!(!depth_zero.contains("\x1b[38;2;"), "{depth_zero:?}");
    assert!(!depth_zero.contains("\x1b[38;5;"), "{depth_zero:?}");
}

fn foreground_escape_before<'a>(output: &'a str, token: &str) -> &'a str {
    let token_offset = output.find(token).unwrap();
    let prefix = &output[..token_offset];
    let escape_offset = prefix.rfind("\x1b[38;").unwrap();
    let escape = &prefix[escape_offset..];
    &escape[..=escape.find('m').unwrap()]
}

#[test]
fn aligned_human_matches_share_one_hit_column() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("two.txt");
    std::fs::write(&corpus, "私猫犬鳥。猫犬鳥。\n").unwrap();

    let output = run_human_with_pattern(
        &corpus,
        "[text=猫] [text=犬].",
        &["--color", "never", "--context", "1", "--align-hits"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = String::from_utf8(output.stdout).unwrap();
    let rows = output.lines().collect::<Vec<_>>();
    assert_eq!(rows.len(), 2, "{output:?}");
    let offsets = rows
        .iter()
        .map(|row| {
            let key = row.find('猫').unwrap();
            row.get(..key)
                .expect("find returns a UTF-8 boundary")
                .width()
        })
        .collect::<Vec<_>>();
    assert_eq!(offsets[0], offsets[1], "{output:?}");
    assert!(rows.iter().all(|row| !row.ends_with(' ')));
}

#[test]
fn direct_dictionary_falls_back_to_the_environment_then_the_installed_default() {
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("one.txt");
    std::fs::write(&corpus, "猫。\n").unwrap();
    let fallback_dictionary = MiniDictionary::new();
    let explicit_dictionary = MiniDictionary::new();

    let fallback = lingrep()
        .env("LINGREP_DICTIONARY_PATH", fallback_dictionary.path())
        .args(["matches", "--pattern", "[]."])
        .arg(&corpus)
        .output()
        .unwrap();
    assert!(
        fallback.status.success(),
        "{}",
        String::from_utf8_lossy(&fallback.stderr)
    );

    let explicit = lingrep()
        .env(
            "LINGREP_DICTIONARY_PATH",
            directory.path().join("missing-env-dictionary"),
        )
        .args(["matches", "--dict-path"])
        .arg(explicit_dictionary.path())
        .args(["--pattern", "[]."])
        .arg(&corpus)
        .output()
        .unwrap();
    assert!(
        explicit.status.success(),
        "{}",
        String::from_utf8_lossy(&explicit.stderr)
    );

    let data_home = directory.path().join("data");
    let missing = lingrep()
        .env_remove("LINGREP_DICTIONARY_PATH")
        .env("XDG_DATA_HOME", &data_home)
        .args(["--json", "matches", "--pattern", "[]."])
        .arg(&corpus)
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    assert!(missing.stdout.is_empty());
    let diagnostic = &parse_jsonl(&missing.stderr)[0]["data"];
    assert_eq!(diagnostic["code"], "invalid_invocation");
    assert!(
        diagnostic["message"]
            .as_str()
            .unwrap()
            .contains("ling dictionary install"),
        "{diagnostic}"
    );

    let installed_directory = data_home.join("lingrep/dictionaries");
    std::fs::create_dir_all(&installed_directory).unwrap();
    std::fs::copy(
        fallback_dictionary.path(),
        installed_directory.join("unidic-cwj-202512.dic"),
    )
    .unwrap();
    let installed = lingrep()
        .env_remove("LINGREP_DICTIONARY_PATH")
        .env("XDG_DATA_HOME", &data_home)
        .args(["matches", "--pattern", "[]."])
        .arg(&corpus)
        .output()
        .unwrap();
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    assert_eq!(installed.stdout, fallback.stdout);
}

#[test]
fn serve_dictionary_falls_back_to_the_environment_then_the_installed_default() {
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("one.txt");
    std::fs::write(&corpus, "猫。\n").unwrap();
    let dictionary = MiniDictionary::new();
    let data_home = directory.path().join("data");
    let serve = |environment: Option<&Path>| {
        let mut command =
            crate::support::under_open_file_limit(crate::support::lingrep_binary_path());
        command.arg("serve").env("XDG_DATA_HOME", &data_home);
        match environment {
            Some(path) => command.env("LINGREP_DICTIONARY_PATH", path),
            None => command.env_remove("LINGREP_DICTIONARY_PATH"),
        };
        crate::support::serve_command(
            directory.path(),
            command,
            &["--input".into(), corpus.clone().into()],
        )
    };

    drop(
        serve(Some(dictionary.path())).unwrap_or_else(|(code, stderr)| {
            panic!("LINGREP_DICTIONARY_PATH: exit {code:?}: {stderr}")
        }),
    );

    let (code, stderr) = serve(None).err().expect("served without a dictionary");
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("ling dictionary install"), "{stderr}");

    let installed_directory = data_home.join("lingrep/dictionaries");
    std::fs::create_dir_all(&installed_directory).unwrap();
    std::fs::copy(
        dictionary.path(),
        installed_directory.join("unidic-cwj-202512.dic"),
    )
    .unwrap();
    drop(
        serve(None)
            .unwrap_or_else(|(code, stderr)| panic!("installed default: exit {code:?}: {stderr}")),
    );
}

#[test]
fn serve_starts_over_prepared_corpora_without_a_dictionary() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("one.txt");
    std::fs::write(&source, "猫。\n").unwrap();
    let artifact = directory.path().join("one.lingcorpus");
    let dictionary = MiniDictionary::new();
    let build = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&source)
        .output()
        .unwrap();
    crate::support::assert_success(&build);

    let mut command = crate::support::under_open_file_limit(crate::support::lingrep_binary_path());
    command
        .arg("serve")
        .env_remove("LINGREP_DICTIONARY_PATH")
        .env("XDG_DATA_HOME", directory.path().join("data"));
    let mut corpus = std::ffi::OsString::from("one=");
    corpus.push(&artifact);
    let server =
        crate::support::serve_command(directory.path(), command, &["--corpus".into(), corpus])
            .unwrap_or_else(|(code, stderr)| panic!("exit {code:?}: {stderr}"));

    let (status, body) = crate::support::get(&server, "/");
    assert_eq!(status, 200, "{body}");

    let mut stream = std::net::TcpStream::connect(&server.address).unwrap();
    let form = "pattern=p+%3A%3D+%5B%5D.&sample=%E7%8C%AB";
    write!(
        stream,
        "POST /api/sample HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}",
        server.address,
        form.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 503"), "{response}");
    assert!(response.contains("ling dictionary install"), "{response}");
}

#[test]
fn tokenize_matches_jsonl_readings_and_reports_unmatched_records() {
    let directory = tempfile::tempdir().unwrap();
    let dictionary_path = directory.path().join("reading.dic");
    let entry = |surface: &str, kana: &str, cost: i32| {
        let mut fields = ["*"; 21];
        fields[0] = "名詞";
        fields[1] = "普通名詞";
        fields[2] = "一般";
        fields[6] = kana;
        fields[7] = surface;
        fields[8] = surface;
        fields[9] = kana;
        fields[10] = surface;
        fields[20] = kana;
        format!("{surface},0,0,{cost},{}\n", fields.join(","))
    };
    let lexicon =
        entry("木魂", "モッコン", 1) + &entry("木魂", "スダマ", 50) + &entry("。", "。", 1);
    let dictionary = vibrato_rkyv::SystemDictionaryBuilder::from_readers(
        lexicon.as_bytes(),
        "1 1\n0 0 0".as_bytes(),
        "DEFAULT 0 1 0\nSPACE 0 1 0\n0x0020 SPACE".as_bytes(),
        "DEFAULT,0,0,100,名詞,普通名詞,一般,*,*,*".as_bytes(),
    )
    .unwrap();
    let mut bytes = Vec::new();
    dictionary.write(&mut bytes).unwrap();
    std::fs::write(&dictionary_path, &bytes).unwrap();

    let run = lingrep_without_dictionary()
        .args([
            "--json",
            "tokenize",
            "--match-reading",
            "--input-format",
            "jsonl",
            "--dict-path",
        ])
        .arg(&dictionary_path)
        .arg("-")
        .write_stdin(concat!(
            "{\"id\":\"alternate\",\"text\":\"木魂\",\"reading\":\"すだま\"}\n",
            "{\"id\":42,\"text\":\"木魂\",\"reading\":\"こだま\"}\n",
            "{\"id\":\"whole\",\"text\":\"木魂。 木魂\",\"reading\":\"すだま。ﾓｯｺﾝ\"}\n",
        ))
        .assert()
        .success();
    let records = parse_jsonl(&run.get_output().stdout);
    assert_eq!(
        records[0]["data"]["ling_version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(records[0]["data"]["reading_constraint"], true);
    assert_eq!(records[1]["data"]["input_id"], "alternate");
    assert_eq!(
        records[1]["data"]["tokens"][0]["attributes"]["unidic.kana"],
        "スダマ"
    );
    assert_eq!(records[1]["data"]["reading_status"], "matched");
    assert_eq!(records[2]["data"]["input_id"], 42);
    assert_eq!(records[2]["data"]["reading_status"], "no_match");
    assert_eq!(records[2]["data"]["tokens"], serde_json::json!([]));
    assert_eq!(records[3]["data"]["input_id"], "whole");
    let kana = records[3]["data"]["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|token| token["attributes"]["unidic.kana"].as_str().unwrap())
        .collect::<String>();
    assert_eq!(kana, "スダマ。モッコン");
    assert_eq!(records[4]["data"]["sentences_emitted"], 3);
    let diagnostics = parse_jsonl(&run.get_output().stderr);
    assert_eq!(diagnostics[0]["data"]["code"], "reading_not_found");

    let user_lexicon = directory.path().join("user.csv");
    let custom = entry("知々夫", "チチブ", 1) + &entry("紀行", "キコウ", 1);
    std::fs::write(&user_lexicon, &custom).unwrap();
    let supplemented = lingrep_without_dictionary()
        .args([
            "--json",
            "tokenize",
            "--match-reading",
            "--input-format",
            "jsonl",
            "--dict-path",
        ])
        .arg(&dictionary_path)
        .arg("--user-lexicon")
        .arg(&user_lexicon)
        .arg("-")
        .write_stdin(
            "{\"id\":\"supplemented\",\"text\":\"知々夫紀行\",\"reading\":\"ちちぶきこう\"}\n",
        )
        .assert()
        .success();
    let supplemented = parse_jsonl(&supplemented.get_output().stdout);
    assert_eq!(
        supplemented[0]["data"]["dictionary_identity"],
        records[0]["data"]["dictionary_identity"]
    );
    assert_eq!(
        supplemented[0]["data"]["user_lexicon_blake3"],
        blake3::hash(custom.as_bytes()).to_hex().as_str()
    );
    assert_ne!(
        supplemented[0]["data"]["analyzer"]["semantic_identity"],
        records[0]["data"]["analyzer"]["semantic_identity"]
    );
    assert_eq!(supplemented[1]["data"]["reading_status"], "matched");
    assert_eq!(
        supplemented[1]["data"]["tokens"][0]["attributes"]["surface"],
        "知々夫"
    );
    assert_eq!(
        supplemented[1]["data"]["tokens"][0]["attributes"]["unidic.lextype"],
        "user"
    );
    assert_eq!(
        supplemented[1]["data"]["tokens"][1]["attributes"]["surface"],
        "紀行"
    );

    let invalid =
        entry("知々夫", "チチブ", 1).replace("名詞,普通名詞,一般,*", "名詞,固有名詞,地名,*");
    std::fs::write(&user_lexicon, invalid).unwrap();
    let rejected = lingrep_without_dictionary()
        .args([
            "--json",
            "tokenize",
            "--match-reading",
            "--input-format",
            "jsonl",
            "--dict-path",
        ])
        .arg(&dictionary_path)
        .arg("--user-lexicon")
        .arg(&user_lexicon)
        .arg("-")
        .write_stdin("{\"text\":\"知々夫\",\"reading\":\"ちちぶ\"}\n")
        .assert()
        .failure();
    let diagnostics = parse_jsonl(&rejected.get_output().stderr);
    assert_eq!(diagnostics[0]["data"]["code"], "dictionary");
    assert!(
        diagnostics[0]["data"]["message"]
            .as_str()
            .unwrap()
            .contains("名詞-固有名詞-地名")
    );
}

#[test]
fn dictionary_search_keeps_homographs_and_matches_stored_unidic_fields() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sample.dic");
    let lexicon = concat!(
        "はし,0,0,1,名詞,普通名詞,一般,*,*,*,ハシ,橋,はし,ハシ\n",
        "はし,0,0,5,名詞,普通名詞,一般,*,*,*,ハシ,箸,はし,ハシ\n",
        "橋脚,0,0,1,名詞,普通名詞,一般,*,*,*,キョウキャク,橋脚\n",
        "行っ,0,0,1,動詞,一般,*,*,五段-ワア行,連用形,オコナウ,行う,行っ,オコナッ\n",
        "行う,0,0,1,動詞,一般,*,*,五段-ワア行,終止形,オコナウ,行う,行う,オコナウ\n",
        "区切り,0,0,1,名詞,普通名詞,一般,*,*,*,クギリ,\"区,切り\"\n",
    );
    let dictionary = vibrato_rkyv::SystemDictionaryBuilder::from_readers(
        lexicon.as_bytes(),
        "1 1\n0 0 0".as_bytes(),
        "DEFAULT 0 1 0\nSPACE 0 1 0\n0x0020 SPACE".as_bytes(),
        "DEFAULT,0,0,100,*".as_bytes(),
    )
    .unwrap();
    let mut bytes = Vec::new();
    dictionary.write(&mut bytes).unwrap();
    std::fs::write(&path, &bytes).unwrap();

    let search = |query: &[&str]| {
        let result = lingrep_without_dictionary()
            .args(["--json", "dictionary", "search", "--dict-path"])
            .arg(&path)
            .args(query)
            .assert()
            .success();
        parse_jsonl(&result.get_output().stdout)
    };
    let rows = search(&["はし"]);
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows[0]["data"]["dictionary"]["blake3"],
        blake3::hash(&bytes).to_hex().as_str()
    );
    assert_eq!(rows[1]["data"]["features"]["lemma"], "橋");
    assert_eq!(rows[1]["data"]["features"]["pos4"], "*");
    assert_eq!(rows[2]["data"]["features"]["lemma"], "箸");
    assert_ne!(rows[1]["data"]["word_id"], rows[2]["data"]["word_id"]);
    assert_eq!(rows[3]["data"]["limited"], false);

    let forms = search(&["行う", "--field", "lemma"]);
    assert_eq!(forms[1]["data"]["surface"], "行っ");
    assert_eq!(forms[2]["data"]["surface"], "行う");

    let limited = search(&[
        "ハ", "--field", "reading", "--match", "prefix", "--limit", "1",
    ]);
    assert_eq!(limited[1]["data"]["surface"], "はし");
    assert_eq!(limited[2]["data"]["limited"], true);
    assert_eq!(
        search(&["区,切り", "--field", "lemma"])[1]["data"]["surface"],
        "区切り"
    );
    assert_eq!(
        search(&["脚", "--match", "contains"])[1]["data"]["surface"],
        "橋脚"
    );
    let empty = search(&["未知語"]);
    assert_eq!(empty.len(), 2);
    assert_eq!(empty[1]["data"]["returned"], 0);
}

#[test]
fn dictionary_inspection_resolves_named_installs_and_reports_the_actual_digest() {
    use lingrep_cli_common::packaged_dictionaries::DEFAULT;

    let data_home = tempfile::tempdir().unwrap();
    let dictionary = MiniDictionary::new();
    let directory = data_home.path().join("lingrep/dictionaries");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::copy(dictionary.path(), directory.join(DEFAULT.file_name)).unwrap();
    let ling = || {
        let mut cmd = lingrep_without_dictionary();
        cmd.env("XDG_DATA_HOME", data_home.path());
        cmd
    };
    let listed = ling()
        .args(["--json", "dictionary", "list"])
        .assert()
        .success();
    let rows = parse_jsonl(&listed.get_output().stdout);
    assert_eq!(rows[0]["data"]["name"], "cwj");
    assert_eq!(
        rows[0]["data"]["installed_path"],
        directory.join(DEFAULT.file_name).to_string_lossy().as_ref()
    );
    assert!(rows[1]["data"].get("installed_path").is_none());

    let inspected = ling()
        .args(["--json", "dictionary", "inspect", "--name", "cwj"])
        .assert()
        .success();
    let rows = parse_jsonl(&inspected.get_output().stdout);
    let digest = blake3::hash(&std::fs::read(dictionary.path()).unwrap());
    assert_eq!(rows[0]["data"]["blake3"], digest.to_hex().as_str());
    assert!(rows[0]["data"].get("edition").is_none());
    ling()
        .args(["dictionary", "inspect", "--name", "novel"])
        .assert()
        .code(2);
}

#[test]
fn dictionary_list_shows_the_install_editions_without_a_local_dictionary() {
    use clap::ValueEnum as _;
    use lingrep_cli_common::packaged_dictionaries::{DEFAULT, DictionaryName};

    let output = lingrep_without_dictionary()
        .env_remove("HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("LINGREP_DICTIONARY_PATH")
        .args(["dictionary", "list"])
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&output.get_output().stdout);
    let names = stdout
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        DictionaryName::value_variants()
            .iter()
            .map(|name| name.0.name)
            .collect::<Vec<_>>(),
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with(&format!("{} (default)", DEFAULT.name)))
    );
}

#[test]
fn dictionary_install_help_omits_the_mirror_environment_value() {
    for help in ["--help", "--help-all"] {
        let output = lingrep()
            .env(
                "LING_DOWNLOAD_BASE",
                "https://review-user:review-password@mirror.example/releases/download",
            )
            .args(["dictionary", "install", help])
            .output()
            .unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("LING_DOWNLOAD_BASE"));
        assert!(!stdout.contains("review-password"));
        assert!(!stdout.contains("review-user"));
    }
}

#[test]
fn dictionary_mirror_authentication_is_sent_without_credentials_in_diagnostics() {
    use std::io::{BufRead, BufReader, Write};

    for use_flag in [false, true] {
        for json in [false, true] {
            for status in [404, 200] {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let port = listener.local_addr().unwrap().port();
                listener.set_nonblocking(true).unwrap();
                let server = std::thread::spawn(move || {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
                    let (stream, _) = loop {
                        match listener.accept() {
                            Ok(connection) => break connection,
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                assert!(std::time::Instant::now() < deadline, "no request arrived");
                                std::thread::sleep(std::time::Duration::from_millis(20));
                            }
                            Err(error) => panic!("{error}"),
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut reader = BufReader::new(&stream);
                    let mut headers = Vec::new();
                    loop {
                        let mut line = String::new();
                        assert!(reader.read_line(&mut line).unwrap() > 0);
                        if line == "\r\n" {
                            break;
                        }
                        headers.push(line.trim_end().to_owned());
                    }
                    let body = if status == 200 {
                        zstd::stream::encode_all(&b"untrusted dictionary"[..], 1).unwrap()
                    } else {
                        Vec::new()
                    };
                    write!(
                        &stream,
                        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    (&stream).write_all(&body).unwrap();
                    headers
                });
                let data_home = tempfile::tempdir().unwrap();

                let mut command = lingrep();
                command
                    .env("XDG_DATA_HOME", data_home.path())
                    .env_remove("HTTP_PROXY")
                    .env_remove("http_proxy")
                    .env_remove("ALL_PROXY")
                    .env_remove("all_proxy")
                    .env("NO_PROXY", "127.0.0.1")
                    .args(["dictionary", "install", "novel"]);
                let base = format!("http://review-user:review-password@127.0.0.1:{port}/mirror/");
                if use_flag {
                    command.env("LING_DOWNLOAD_BASE", "https://unreachable.invalid");
                    command.args(["--download-base", &base]);
                } else {
                    command.env("LING_DOWNLOAD_BASE", &base);
                }
                if json {
                    command.arg("--json");
                }
                let output = command.output().unwrap();

                let headers = server.join().unwrap();
                assert_eq!(
                    headers[0],
                    "GET /mirror/unidic-202512/unidic-novel-202512.dic.zst HTTP/1.1"
                );
                assert!(headers.iter().any(|line| {
                    line.split_once(':').is_some_and(|(name, value)| {
                        name.eq_ignore_ascii_case("authorization")
                            && value.trim() == "Basic cmV2aWV3LXVzZXI6cmV2aWV3LXBhc3N3b3Jk"
                    })
                }));
                assert!(!output.status.success());
                let stderr = String::from_utf8_lossy(&output.stderr);
                let stdout = String::from_utf8_lossy(&output.stdout);
                assert!(!stderr.contains("review-password"));
                assert!(!stderr.contains("review-user"));
                assert!(!stdout.contains("review-password"));
                if status == 404 {
                    assert!(
                        stderr.contains(&format!("http://127.0.0.1:{port}/mirror/unidic-202512/")),
                        "{stderr}"
                    );
                } else {
                    assert!(
                        stderr.contains("downloaded dictionary has BLAKE3"),
                        "{stderr}"
                    );
                }
                assert!(
                    !data_home
                        .path()
                        .join("lingrep/dictionaries/unidic-novel-202512.dic")
                        .exists()
                );
            }
        }
    }
}

#[test]
fn empty_read_buffers_do_not_claim_source_eof() {
    let (mut stdin_reader, stdin) = StdinReader::new(Cursor::new(b"stdin"));
    assert_eq!(stdin_reader.read(&mut []).unwrap(), 0);
    assert_eq!(stdin.observed_content_digest(), None);
    let (mut stdin_reader, stdin) = StdinReader::new(Cursor::new(b"stdin"));
    let mut bytes = Vec::new();
    stdin_reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"stdin");
    assert!(stdin.observed_content_digest().is_some());

    let filesystem = SourceObservation::new();
    let mut filesystem_reader =
        HashingReader::new(Cursor::new(b"file"), filesystem.clone(), "a.md").unwrap();
    assert_eq!(filesystem_reader.read(&mut []).unwrap(), 0);
    let mut bytes = Vec::new();
    filesystem_reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"file");
    assert_eq!(filesystem.finish().unwrap().document_count(), 1);
}

#[test]
fn bounded_record_reader_rejects_unterminated_records_without_retaining_them() {
    for source_name in ["plain.txt", "document.md", "documents.jsonl"] {
        let input = vec![b'x'; 64];
        let reader = BufReader::with_capacity(3, Cursor::new(input));
        let (mut bounded, stats) = BoundedRecordReader::new(reader, 8, source_name);
        let mut exposed = String::new();

        let error = bounded.read_to_string(&mut exposed).unwrap_err();
        let error = error
            .get_ref()
            .and_then(|error| error.downcast_ref::<BoundedRecordError>())
            .expect("typed bounded-record error");

        assert_eq!(error.source_name, source_name);
        assert_eq!(error.record_ordinal, 0);
        assert_eq!(error.actual_at_least, 9);
        assert_eq!(error.limit, 8);
        assert!(exposed.is_empty());
        assert!(stats.max_retained_bytes() <= 9);
    }
}

#[test]
fn bounded_record_reader_preserves_normal_multi_sentence_records() {
    let input = "猫。犬。\n鳥。\n";
    let reader = BufReader::with_capacity(2, Cursor::new(input.as_bytes()));
    let (mut bounded, stats) = BoundedRecordReader::new(reader, 16, "plain.txt");
    let mut output = String::new();

    bounded.read_to_string(&mut output).unwrap();

    assert_eq!(output, input);
    assert!(stats.max_retained_bytes() <= 17);
}

#[test]
fn completed_identity_requires_the_exact_ordered_logical_inventory_digest() {
    let mut observation = OrderedInventoryObservation::default();
    observation.observe("a.md").unwrap();
    let discovery = lingrep_core::corpus::DiscoveryReport {
        inventory: lingrep_core::corpus::InventoryStats {
            documents: 1,
            ..Default::default()
        },
        configured_limits: Default::default(),
        observed: Default::default(),
        ordered_inventory_digest: [0; 32],
    };

    assert!(matches!(
        validate_ordered_inventory(&observation, &discovery),
        Err(ExecutionError::InventoryMismatch)
    ));
}

#[test]
fn direct_formats_reject_oversized_physical_records_before_parsing() {
    let directory = TempDir::new().unwrap();
    let dictionary = MiniDictionary::new();
    let fixtures = [
        ("plain.txt", "x".repeat(64)),
        ("document.md", "x".repeat(64)),
        (
            "documents.jsonl",
            format!("{{\"sentences\":[\"{}\"]}}", "x".repeat(64)),
        ),
    ];

    for (name, contents) in fixtures {
        let path = directory.path().join(name);
        std::fs::write(&path, contents).unwrap();
        let output = lingrep()
            .arg("--json")
            .arg("matches")
            .arg("--dict-path")
            .arg(dictionary.path())
            .arg("--pattern")
            .arg("[].")
            .arg("--max-sentence-bytes")
            .arg("32")
            .arg("--max-record-bytes")
            .arg("32")
            .arg(&path)
            .output()
            .unwrap();

        assert_eq!(output.status.code(), Some(1), "{name}");
        let diagnostic = parse_jsonl(&output.stderr);
        assert_eq!(
            diagnostic[0]["data"]["code"],
            "input_record_too_large",
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(diagnostic[0]["data"]["location"]["source_name"], name);
        assert_eq!(
            diagnostic[0]["data"]["location"]["corpus_sentence_ordinal"],
            0
        );
        assert_eq!(diagnostic[0]["data"]["stage"], "input");
        let events = parse_jsonl(&output.stdout);
        assert_eq!(diagnostic[0]["data"]["run_id"], events[0]["data"]["run_id"]);
        assert!(!event_types(&parse_jsonl(&output.stdout)).contains(&"complete"));
    }
}

#[test]
fn oversized_record_diagnostic_separates_physical_record_and_global_sentence_ordinals() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("records.txt");
    std::fs::write(&path, format!("猫。犬。\n{}", "x".repeat(64))).unwrap();

    let output = run_direct(
        &path,
        &[
            "--json",
            "--max-sentence-bytes",
            "32",
            "--max-record-bytes",
            "32",
        ],
    );

    assert_eq!(output.status.code(), Some(1));
    let diagnostic = assert_post_run_diagnostic(&output, "input_record_too_large", "input");
    assert_eq!(diagnostic["data"]["location"]["corpus_sentence_ordinal"], 2);
    assert!(
        diagnostic["data"]["message"]
            .as_str()
            .unwrap()
            .contains("Input record 1")
    );
}

#[test]
fn direct_markdown_bounds_cumulative_frontmatter_by_the_raw_stage_limit() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("metadata.md");
    let mut contents = String::from("---\n");
    for _ in 0..20 {
        contents.push_str("# x\n");
    }
    contents.push_str("---\n本文。\n");
    std::fs::write(&path, contents).unwrap();

    let output = run_direct(
        &path,
        &[
            "--json",
            "--max-sentence-bytes",
            "64",
            "--batch-raw-bytes",
            "64",
        ],
    );

    assert_eq!(output.status.code(), Some(1));
    let diagnostic = assert_post_run_diagnostic(&output, "input", "input");
    assert_eq!(diagnostic["data"]["location"]["source_name"], "metadata.md");
    assert_eq!(diagnostic["data"]["location"]["corpus_sentence_ordinal"], 0);
    assert!(
        diagnostic["data"]["message"]
            .as_str()
            .unwrap()
            .contains("frontmatter")
    );
    assert!(!event_types(&parse_jsonl(&output.stdout)).contains(&"complete"));
}

#[test]
fn context_is_bounded_and_does_not_change_the_match() {
    let tokens = ["左2", "左1", "鍵", "右1", "右2"]
        .into_iter()
        .map(token)
        .collect::<Vec<_>>();

    let (left, right) = project_context(&tokens, 2..3, 1);

    assert_eq!(orths(&left), ["左1"]);
    assert_eq!(orths(&right), ["右1"]);
    assert_eq!(orths(&tokens[2..3]), ["鍵"]);
}

#[test]
fn matched_surface_rejects_a_token_without_surface_or_text_with_sentence_and_token_location() {
    let mut tokens = vec![token("有"), TokenInfo::default()];
    tokens[1].set_lemma("fallback-must-not-be-used");
    let location = SentenceLocation {
        lookaround_divisions: None,
        source_metadata: None,
        corpus_sentence_ordinal: 7,
        document_id: lingrep_core::corpus::DocumentId::new(2),
        document_ordinal: 2,
        document_sentence_ordinal: 3,
        source_name: "a.md".into(),
    };

    assert_eq!(
        matched_orth_tokens(&[token("猫"), token("犬")], 0..2, &location).unwrap(),
        ["猫", "犬"]
    );
    let error = matched_surface(&tokens, 0..2, &location).unwrap_err();
    assert_eq!(
        matched_orth_tokens(&tokens, 0..2, &location).unwrap_err(),
        error
    );

    assert_eq!(error.attribute, "text");
    assert_eq!(error.corpus_sentence_ordinal, 7);
    assert_eq!(error.token_index, 1);
    assert_eq!(error.source_name, "a.md");
    assert!(matches!(
        ExecutionError::from(error),
        ExecutionError::MissingRequiredAttribute {
            attribute: "text",
            corpus_sentence_ordinal: 7,
            token_index: 1,
            ..
        }
    ));
}

#[test]
fn a_deferred_oversized_sentence_retains_its_typed_resource_failure() {
    let document = DocumentId::new(0);
    let events = vec![
        Ok(AdmittedCorpusEvent::DocumentStart {
            id: document,
            source_name: "a.md".into(),
            metadata: Box::new([]),
        }),
        Ok(AdmittedCorpusEvent::Sentence(AdmittedSentence {
            annotations: Box::new([]),
            structure: Default::default(),
            id: SentenceId::new(0),
            document_id: document,
            document_sentence_ordinal: 0,
            text: "a".into(),
            words: None,
            document_relations: None,
            enhanced_graph: None,
            active_labels: Box::new([]),
            metadata: Box::new([]),
        })),
        Ok(AdmittedCorpusEvent::Sentence(AdmittedSentence {
            annotations: Box::new([]),
            structure: Default::default(),
            id: SentenceId::new(1),
            document_id: document,
            document_sentence_ordinal: 1,
            text: "oversized".into(),
            words: None,
            document_relations: None,
            enhanced_graph: None,
            active_labels: Box::new([]),
            metadata: Box::new([]),
        })),
    ];
    let mut source = source_from_events(events.into_iter());
    let limits = MatcherLimits {
        max_sentence_bytes: 4,
        max_input_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
        max_stage_sentences: 8,
        max_stage_input_bytes: 8,
        max_tokenized_bytes: 1024,
    };

    assert!(source.next_batch(&limits).unwrap().is_some());
    assert!(matches!(
        source.next_batch(&limits),
        Err(ExecutionError::SentenceTooLarge {
            ordinal: 1,
            actual: 9,
            limit: 4,
            ..
        })
    ));
}

#[test]
fn deferred_source_errors_use_the_global_next_sentence_ordinal() {
    let document = DocumentId::new(0);
    let events = vec![
        Ok(AdmittedCorpusEvent::DocumentStart {
            id: document,
            source_name: "a.md".into(),
            metadata: Box::new([]),
        }),
        Ok(AdmittedCorpusEvent::Sentence(AdmittedSentence {
            annotations: Box::new([]),
            structure: Default::default(),
            id: SentenceId::new(0),
            document_id: document,
            document_sentence_ordinal: 0,
            text: "a".into(),
            words: None,
            document_relations: None,
            enhanced_graph: None,
            active_labels: Box::new([]),
            metadata: Box::new([]),
        })),
        Ok(AdmittedCorpusEvent::DocumentEnd { id: document }),
        Err(std::io::Error::other("later read failure")),
    ];
    let mut source = source_from_events(events.into_iter());

    assert!(
        source
            .next_batch(&MatcherLimits::default())
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        source.next_batch(&MatcherLimits::default()),
        Err(ExecutionError::Input { ordinal: 1, .. })
    ));
}

#[test]
fn completed_stdin_reports_stream_digest_but_no_corpus_identity() {
    let dictionary = MiniDictionary::new();
    let output = lingrep()
        .arg("--json")
        .arg("matches")
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg("--pattern")
        .arg("[].")
        .arg("-")
        .write_stdin("猫。\n")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events = parse_jsonl(&output.stdout);
    validate_query_jsonl(&output.stdout).unwrap();
    assert_eq!(events[0]["type"], "run");
    assert_eq!(events[0]["data"]["corpus_kind"], "stdin");
    assert!(events[0]["data"]["stream_id"].as_str().is_some());
    let complete = events.last().unwrap();
    assert_eq!(complete["type"], "complete");
    assert_eq!(complete["data"]["coverage"], "full");
    assert_eq!(complete["data"]["termination"], "eof");
    assert!(
        complete["data"]["observed_content_digest"]
            .as_str()
            .is_some()
    );
    assert!(complete["data"].get("source_identity").is_none());
    assert!(complete["data"].get("analysis_identity").is_none());
}

#[test]
fn limited_stdin_keeps_stream_identity_without_claiming_a_full_digest() {
    let dictionary = MiniDictionary::new();
    let output = lingrep()
        .args(["--json", "matches", "--dict-path"])
        .arg(dictionary.path())
        .args(["--pattern", "[].", "--limit", "1", "-"])
        .write_stdin("猫。\n犬。\n")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    validate_query_jsonl(&output.stdout).unwrap();
    let events = parse_jsonl(&output.stdout);
    let run = &events[0]["data"];
    let complete = &events.last().unwrap()["data"];
    assert!(run["stream_id"].is_string());
    assert_eq!(complete["stream_id"], run["stream_id"]);
    assert_eq!(complete["coverage"], "prefix");
    assert_eq!(complete["termination"], "result_limit");
    assert!(complete["observed_content_digest"].is_null());
}

#[test]
fn stdin_requires_the_explicit_dash_root() {
    fn run(root: Option<&str>) -> Output {
        let dictionary = MiniDictionary::new();
        let mut command = lingrep();
        command
            .arg("--json")
            .arg("matches")
            .arg("--dict-path")
            .arg(dictionary.path())
            .arg("--pattern")
            .arg("[].");
        if let Some(root) = root {
            command.arg(root);
        }
        command.write_stdin("猫。\n").output().unwrap()
    }

    let omitted = run(None);
    let dash = run(Some("-"));
    assert_eq!(omitted.status.code(), Some(2));
    assert!(dash.status.success());
    assert!(omitted.stdout.is_empty());
    validate_query_jsonl(&dash.stdout).unwrap();
}

#[test]
fn completed_filesystem_run_moves_identity_from_pending_to_known() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("one.txt");
    std::fs::write(&corpus, "猫。\n").unwrap();

    let output = run_direct(&corpus, &[]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events = parse_jsonl(&output.stdout);
    assert_eq!(events[0]["data"]["corpus_kind"], "direct");
    assert_eq!(events[0]["data"]["state"], "pending");
    assert!(events[0]["data"].get("source_identity").is_none());
    let complete = events.last().unwrap();
    assert_eq!(complete["data"]["corpus_kind"], "direct");
    assert_eq!(complete["data"]["state"], "known");
    assert!(complete["data"]["source_identity"].as_str().is_some());
    assert!(complete["data"]["analysis_identity"].as_str().is_some());
    assert_eq!(complete["data"]["inventory"]["documents"], 1);
    assert_eq!(complete["data"]["counters"]["documents_admitted"], 1);
}

#[test]
fn full_parallel_jsonl_matching_batches_short_documents() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("sentences.jsonl");
    std::fs::write(
        &corpus,
        concat!(
            "{\"sentences\":[\"猫。\"]}\n",
            "{\"sentences\":[\"犬。\"]}\n",
            "{\"sentences\":[\"鳥。\"]}\n",
        ),
    )
    .unwrap();

    let args = ["--batch-sentences", "2", "--batch-raw-bytes", "12"];
    let serial = run_direct(&corpus, &[&args[..], &["--workers", "1"]].concat());
    let parallel = run_direct(&corpus, &[&args[..], &["--workers", "4"]].concat());
    let limited = run_direct(
        &corpus,
        &[&args[..], &["--workers", "4", "--limit", "1"]].concat(),
    );

    for output in [&serial, &parallel, &limited] {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        validate_query_jsonl(&output.stdout).unwrap();
    }
    assert_eq!(match_events(&parallel), match_events(&serial));
    let events = parse_jsonl(&parallel.stdout);
    let completion = &events.last().unwrap()["data"];
    assert_eq!(completion["counters"]["documents_admitted"], 3);
    assert_eq!(completion["resources"]["staged_raw_bytes"], 12);

    let events = parse_jsonl(&limited.stdout);
    let completion = &events.last().unwrap()["data"];
    assert_eq!(completion["coverage"], "prefix");
    assert_eq!(completion["counters"]["documents_admitted"], 1);
    assert_eq!(completion["resources"]["staged_raw_bytes"], 6);
}

#[test]
fn analyzer_segmented_jsonl_batches_charge_each_output_sentence() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("sentences.jsonl");
    std::fs::write(
        &corpus,
        concat!(
            "{\"sentences\":[\"猫。犬。\",\"小さな鳥。\"]}\n",
            "{\"sentences\":[\"大きな牛。\"]}\n",
            "{\"sentences\":[\"魚。\"]}\n",
        ),
    )
    .unwrap();

    let args = ["--segmentation", "analyzer", "--batch-raw-bytes", "64"];
    let serial = run_direct(
        &corpus,
        &[&args[..], &["--workers", "1", "--batch-sentences", "8"]].concat(),
    );
    let parallel = run_direct(
        &corpus,
        &[&args[..], &["--workers", "4", "--batch-sentences", "2"]].concat(),
    );
    let limited = run_direct(
        &corpus,
        &[
            &args[..],
            &["--workers", "4", "--batch-sentences", "8", "--limit", "1"],
        ]
        .concat(),
    );

    for output in [&serial, &parallel, &limited] {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        validate_query_jsonl(&output.stdout).unwrap();
    }
    assert_eq!(match_events(&parallel), match_events(&serial));

    let events = parse_jsonl(&parallel.stdout);
    let completion = &events.last().unwrap()["data"];
    assert_eq!(completion["counters"]["documents_admitted"], 3);
    assert_eq!(completion["counters"]["sentences_admitted"], 5);
    assert_eq!(completion["resources"]["staged_raw_bytes"], 30);

    let events = parse_jsonl(&limited.stdout);
    let completion = &events.last().unwrap()["data"];
    assert_eq!(completion["coverage"], "prefix");
    assert_eq!(completion["counters"]["documents_admitted"], 1);
}

#[test]
fn analyzer_segmented_jsonl_preserves_limit_failures_after_the_prefix() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("oversized.jsonl");

    for (segment, extra, code, message) in [
        (
            "犬。鳥。牛。",
            &["--batch-sentences", "2"][..],
            "execution",
            "source returned 3 sentences; limit is 2",
        ),
        (
            "\u{0344}。犬。",
            &[
                "--normalization",
                "nfc",
                "--max-sentence-bytes",
                "11",
                "--batch-sentences",
                "1",
            ],
            "sentence_too_large",
            "13 bytes; the limit is 11 bytes",
        ),
    ] {
        std::fs::write(
            &corpus,
            format!("{{\"sentences\":[\"猫。\"]}}\n{{\"sentences\":[\"{segment}\"]}}\n"),
        )
        .unwrap();
        let args = ["--segmentation", "analyzer", "--workers", "4"];
        let output = run_direct(&corpus, &[&args[..], extra].concat());

        assert_eq!(output.status.code(), Some(1));
        let events = parse_jsonl(&output.stdout);
        assert!(!events.iter().any(|event| event["type"] == "complete"));
        assert!(!match_events(&output).is_empty());
        let diagnostic = parse_jsonl(&output.stderr);
        assert!(diagnostic.iter().any(|event| {
            event["data"]["code"] == code
                && event["data"]["message"]
                    .as_str()
                    .is_some_and(|value| value.contains(message))
        }));
    }
}

#[test]
fn direct_pattern_events_and_analysis_identity_are_invariant_to_worker_and_batch_choices() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("sentences.txt");
    std::fs::write(&corpus, "猫。犬。鳥。\n").unwrap();

    let one = run_direct(
        &corpus,
        &[
            "--workers",
            "1",
            "--batch-sentences",
            "1",
            "--batch-raw-bytes",
            "65536",
        ],
    );
    let four = run_direct(
        &corpus,
        &[
            "--workers",
            "4",
            "--batch-sentences",
            "3",
            "--batch-raw-bytes",
            "196608",
        ],
    );

    for output in [&one, &four] {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        validate_query_jsonl(&output.stdout).unwrap();
    }
    let pattern_events = |bytes: &[u8]| {
        parse_jsonl(bytes)
            .into_iter()
            .filter(|event| event["type"] == "definition")
            .collect::<Vec<_>>()
    };
    assert_eq!(pattern_events(&one.stdout), pattern_events(&four.stdout));
    let one = parse_jsonl(&one.stdout);
    let four = parse_jsonl(&four.stdout);
    assert_eq!(
        one.last().unwrap()["data"]["analysis_identity"],
        four.last().unwrap()["data"]["analysis_identity"]
    );
    let run = &four[0]["data"];
    assert_eq!(run["worker_count"], 4);
    assert_eq!(run["execution_limits"]["max_stage_sentences"], 3);
    assert_eq!(run["execution_limits"]["max_stage_input_bytes"], 196_608);
}

#[test]
fn markdown_semantics_and_identities_do_not_depend_on_an_unused_raw_batch_bound() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("document.md");
    std::fs::write(&corpus, "---\ntitle: bounded identity\n---\n\n猫。犬。\n").unwrap();

    let smaller = run_direct(
        &corpus,
        &[
            "--workers",
            "1",
            "--batch-sentences",
            "1",
            "--batch-raw-bytes",
            "65536",
        ],
    );
    let larger = run_direct(
        &corpus,
        &[
            "--workers",
            "4",
            "--batch-sentences",
            "3",
            "--batch-raw-bytes",
            "196608",
        ],
    );

    for output in [&smaller, &larger] {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        validate_query_jsonl(&output.stdout).unwrap();
    }
    let result_lines = |bytes: &[u8]| {
        bytes
            .split_inclusive(|byte| *byte == b'\n')
            .filter(|line| {
                matches!(
                    serde_json::from_slice::<Value>(line).unwrap()["type"].as_str(),
                    Some("definition" | "match")
                )
            })
            .map(<[u8]>::to_vec)
            .collect::<Vec<_>>()
    };
    assert_eq!(result_lines(&smaller.stdout), result_lines(&larger.stdout));
    let smaller = parse_jsonl(&smaller.stdout);
    let larger = parse_jsonl(&larger.stdout);
    assert_eq!(
        smaller[0]["data"]["reader_identity"],
        larger[0]["data"]["reader_identity"]
    );
    for field in ["source_identity", "analysis_identity"] {
        assert_eq!(
            smaller.last().unwrap()["data"][field],
            larger.last().unwrap()["data"][field]
        );
    }
}

#[test]
fn a_global_limit_stops_after_one_match_across_two_patterns() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("one.txt");
    std::fs::write(&corpus, "猫。\n").unwrap();
    let catalog = directory.path().join("two.lx");
    std::fs::write(&catalog, "a := [].\nb := [].\n").unwrap();
    let dictionary = MiniDictionary::new();

    let output = lingrep()
        .arg("--json")
        .arg("matches")
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg("--patterns")
        .arg(&catalog)
        .arg("--limit")
        .arg("1")
        .arg(&corpus)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events = parse_jsonl(&output.stdout);
    assert_eq!(
        event_types(&events),
        ["run", "definition", "definition", "match", "complete"]
    );
    assert_eq!(events[3]["data"]["sequence"], 0);
    assert_eq!(events[4]["data"]["coverage"], "prefix");
    assert_eq!(events[4]["data"]["state"], "prefix_unavailable");
    assert_eq!(events[4]["data"]["counters"]["records_emitted"], 1);
    assert_eq!(events[4]["data"]["termination"], "result_limit");
}

#[test]
fn inline_and_equivalent_file_catalogs_share_the_semantic_fingerprint() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("one.txt");
    std::fs::write(&corpus, "猫。\n").unwrap();
    let catalog = directory.path().join("one.lx");
    std::fs::write(&catalog, "inline := [].\n").unwrap();

    let inline = run_direct(&corpus, &[]);
    let dictionary = MiniDictionary::new();
    let file = lingrep()
        .arg("--json")
        .arg("matches")
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg("--patterns")
        .arg(&catalog)
        .arg(&corpus)
        .output()
        .unwrap();

    assert!(inline.status.success());
    assert!(file.status.success());
    let fingerprint = |output: &Output| {
        parse_jsonl(&output.stdout)[0]["data"]["catalog_fingerprint"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(fingerprint(&inline), fingerprint(&file));
}

#[cfg(unix)]
fn corpus_with_match_then_dangling_link() -> TempDir {
    use std::os::unix::fs::symlink;

    let directory = TempDir::new().unwrap();
    let nested = directory.path().join("nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("a.md"), "猫。\n").unwrap();
    symlink(nested.join("missing.md"), nested.join("z.md")).unwrap();
    directory
}

#[cfg(unix)]
#[test]
fn later_discovery_failure_preserves_only_the_committed_prefix() {
    let fixture = corpus_with_match_then_dangling_link();
    let output = run_direct_with_pattern(fixture.path(), "[text=猫].", &["--json"]);

    assert_eq!(output.status.code(), Some(1));
    let events = parse_jsonl(&output.stdout);
    assert_eq!(event_types(&events), ["run", "definition", "match"]);
    assert_eq!(events[2]["data"]["source_name"], "nested/a.md");
    let diagnostic = assert_post_run_diagnostic(&output, "dangling_link", "input");
    assert_eq!(diagnostic["data"]["location"]["source_name"], "nested/z.md");

    let limited = run_direct_with_pattern(fixture.path(), "[text=猫].", &["--limit", "1"]);
    assert!(
        limited.status.success(),
        "{}",
        String::from_utf8_lossy(&limited.stderr)
    );
    let events = parse_jsonl(&limited.stdout);
    assert_eq!(events.last().unwrap()["type"], "complete");
    assert_eq!(events.last().unwrap()["data"]["coverage"], "prefix");
    assert_eq!(
        events.last().unwrap()["data"]["state"],
        "prefix_unavailable"
    );
}

#[test]
fn match_tsv_is_the_exact_eleven_column_projection() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("one.txt");
    std::fs::write(&corpus, "左。鍵。右。\n").unwrap();

    let output = run_direct(&corpus, &["--tsv", "--context", "1"]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for line in output.stdout.split(|byte| *byte == b'\n') {
        if !line.is_empty() {
            assert_eq!(line.split(|byte| *byte == b'\t').count(), 11);
        }
    }
    assert!(
        !output
            .stdout
            .windows(10)
            .any(|window| window == b"\"complete\"")
    );
}

#[test]
fn closed_stdout_is_failure_and_never_publishes_complete() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("many.txt");
    std::fs::write(&corpus, "猫。\n".repeat(20_000)).unwrap();
    let (_dictionary, mut child) = raw_long_running_command(&corpus, &[]);
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert!(first.contains("\"type\":\"run\""));
    drop(reader);

    let status = child.wait().unwrap();
    let mut stderr = Vec::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_end(&mut stderr)
        .unwrap();

    assert_eq!(status.code(), Some(1));
    let diagnostic = parse_jsonl(&stderr);
    assert_eq!(diagnostic[0]["data"]["code"], "broken_pipe");
    assert_eq!(diagnostic[0]["data"]["stage"], "output");
    assert_eq!(
        diagnostic[0]["data"]["run_id"],
        parse_jsonl(first.as_bytes())[0]["data"]["run_id"]
    );
}

#[cfg(unix)]
fn raw_long_running_command(root: &std::path::Path, extra: &[&str]) -> (MiniDictionary, Child) {
    let dictionary = MiniDictionary::new();
    let mut command = lingrep_std();
    command
        .arg("--json")
        .arg("matches")
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg("--pattern")
        .arg("[].")
        .arg("--batch-sentences")
        .arg("1");
    command
        .args(extra)
        .arg(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command.spawn().unwrap();
    (dictionary, child)
}

#[test]
fn post_run_resource_and_parser_failures_are_typed_and_located() {
    let directory = TempDir::new().unwrap();

    let oversized = directory.path().join("oversized.txt");
    std::fs::write(&oversized, "猫。\n").unwrap();
    let output = run_direct(&oversized, &["--json", "--max-sentence-bytes", "2"]);
    assert_eq!(output.status.code(), Some(1));
    let diagnostic = assert_post_run_diagnostic(&output, "sentence_too_large", "input");
    assert_eq!(
        diagnostic["data"]["location"]["source_name"],
        "oversized.txt"
    );
    assert_eq!(diagnostic["data"]["location"]["corpus_sentence_ordinal"], 0);

    let malformed = directory.path().join("malformed.jsonl");
    std::fs::write(&malformed, "{not-json}\n").unwrap();
    let output = run_direct(&malformed, &["--json"]);
    assert_eq!(output.status.code(), Some(1));
    let diagnostic = assert_post_run_diagnostic(&output, "input", "input");
    assert_eq!(
        diagnostic["data"]["location"]["source_name"],
        "malformed.jsonl"
    );
    assert_eq!(diagnostic["data"]["location"]["corpus_sentence_ordinal"], 0);

    let corpus = directory.path().join("corpus");
    std::fs::create_dir(&corpus).unwrap();
    std::fs::write(corpus.join("a.md"), "猫。\n").unwrap();
    std::fs::write(corpus.join("b.md"), "犬。\n").unwrap();
    let output = run_direct(&corpus, &["--json", "--max-documents", "1"]);
    assert_eq!(output.status.code(), Some(1));
    let diagnostic = assert_post_run_diagnostic(&output, "traversal_limit", "input");
    assert_eq!(diagnostic["data"]["location"]["source_name"], "b.md");
}

#[test]
fn root_index_limit_diagnostic_uses_logical_dot_without_the_absolute_root() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("corpus");
    std::fs::create_dir(&corpus).unwrap();
    std::fs::write(corpus.join("a.md"), "猫。\n").unwrap();

    let output = run_direct(&corpus, &["--json", "--max-source-index-bytes", "1"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(
        output.stdout.is_empty(),
        "root validation must precede run publication: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let diagnostics = parse_jsonl(&output.stderr);
    assert_eq!(diagnostics.len(), 1);
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic["data"]["code"], "traversal_limit");
    assert_eq!(diagnostic["data"]["stage"], "input");
    assert!(diagnostic["data"]["run_id"].is_null());
    assert_eq!(diagnostic["data"]["location"]["source_name"], ".");
    assert!(!String::from_utf8_lossy(&output.stderr).contains(&corpus.display().to_string()));
}

#[cfg(unix)]
#[test]
fn dangling_and_missing_roots_use_discovery_classification_at_logical_dot() {
    use std::os::unix::fs::symlink;

    let directory = TempDir::new().unwrap();
    let dangling = directory.path().join("dangling.md");
    symlink("absent.md", &dangling).unwrap();
    let missing = directory.path().join("ordinary-missing.md");

    for (root, code) in [(&dangling, "dangling_link"), (&missing, "discovery_io")] {
        let output = run_direct(root, &["--json"]);

        assert_eq!(output.status.code(), Some(1));
        assert!(
            output.stdout.is_empty(),
            "root validation must precede run publication: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let diagnostics = parse_jsonl(&output.stderr);
        assert_eq!(diagnostics.len(), 1);
        let diagnostic = &diagnostics[0];
        assert_eq!(diagnostic["data"]["code"], code);
        assert_eq!(diagnostic["data"]["stage"], "input");
        assert!(diagnostic["data"]["run_id"].is_null());
        assert_eq!(diagnostic["data"]["location"]["source_name"], ".");
        assert!(!String::from_utf8_lossy(&output.stderr).contains(&root.display().to_string()));
    }
}

#[cfg(unix)]
fn signal_after_first_line(signal: i32, extra: &[&str]) -> Output {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("many.txt");
    std::fs::write(&corpus, "猫。\n".repeat(100_000)).unwrap();
    let (_dictionary, mut child) = raw_long_running_command(&corpus, extra);
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert!(first.contains("\"type\":\"run\""));
    crate::support::signal_child(&child, signal).unwrap();
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).unwrap();
    let status = child.wait().unwrap();
    let mut stdout = first.into_bytes();
    stdout.extend(rest);
    let mut stderr = Vec::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_end(&mut stderr)
        .unwrap();
    Output {
        status,
        stdout,
        stderr,
    }
}

#[cfg(unix)]
#[test]
fn first_sigint_cancels_between_pushes_and_exits_130_without_complete() {
    for extra in [&[][..], &["--retain", "5"][..]] {
        let output = signal_after_first_line(libc::SIGINT, extra);
        assert_eq!(output.status.code(), Some(130));
        let events = parse_jsonl(&output.stdout);
        assert!(!event_types(&events).contains(&"complete"));
        if !extra.is_empty() {
            assert!(!event_types(&events).contains(&"match"));
        }
    }
}

#[cfg(unix)]
#[test]
fn first_sigterm_cancels_between_pushes_and_exits_143_without_complete() {
    for extra in [&[][..], &["--retain", "5"][..]] {
        let output = signal_after_first_line(libc::SIGTERM, extra);
        assert_eq!(output.status.code(), Some(143));
        let events = parse_jsonl(&output.stdout);
        assert!(!event_types(&events).contains(&"complete"));
        if !extra.is_empty() {
            assert!(!event_types(&events).contains(&"match"));
        }
    }
}

/// Bytes the child has written to its stdout pipe that nobody has read.
///
/// `FIONREAD` on the read end is the only way to see the *writer's* state from
/// here without consuming the very backpressure being established.
#[cfg(unix)]
fn buffered_on_pipe(reader: &BufReader<std::process::ChildStdout>) -> usize {
    let pending =
        rustix::io::ioctl_fionread(reader.get_ref()).expect("FIONREAD on the child's stdout pipe");
    pending.try_into().unwrap()
}

/// Block until the child is parked in `write` on a full stdout pipe.
///
/// A pipe whose buffered byte count stops growing while this side reads nothing
/// is a pipe whose writer is blocked, and a blocked writer cannot reach
/// `TerminalArbiter::try_claim_completion`. That is a *state*, not a moment: it
/// persists until this test chooses to drain, which is what lets the caller
/// order a signal against it.
#[cfg(unix)]
fn wait_until_parked_on_backpressure(reader: &BufReader<std::process::ChildStdout>) {
    let mut previous = 0;
    let mut stable = 0;
    for _ in 0..1_000 {
        let pending = buffered_on_pipe(reader);
        stable = if pending > 0 && pending == previous {
            stable + 1
        } else {
            0
        };
        if stable == 3 {
            return;
        }
        previous = pending;
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("child never filled its stdout pipe");
}

/// A configured `--limit` must not let a cancelled run claim completion.
///
/// The ordering here is established by backpressure rather than by racing the
/// signal against the run, because the race has no predictable order: a run that
/// finishes before the signal lands exits 0, so a
/// test that signals a short run and asserts 130 pins an interleaving and not a
/// contract. `--limit 1` over a matching corpus completes in the time it takes
/// to deliver a signal.
///
/// So the child is parked mid-publication instead: its result set is far larger
/// than the pipe can hold, it blocks writing, and it stays blocked until this
/// test drains. Cancellation is therefore observed first by construction, and
/// the assertion is about `TerminalArbiter`'s wiring rather than about which
/// thread the scheduler happened to pick.
///
/// The limit is reachable — 100,000 sentences supply 200,000 single-token
/// matches — so the run is on course to claim completion and must not. Whether
/// the limit is reached *simultaneously* with the signal is not separately
/// reachable, and is not a distinct contract: the arbiter is one CAS, pinned by
/// `terminal::tests::first_signal_atomically_wins_over_completion_and_later_signals`.
#[cfg(unix)]
#[test]
fn cancellation_wins_over_a_configured_result_limit_in_the_process_protocol() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("many.txt");
    std::fs::write(&corpus, "猫。\n".repeat(100_000)).unwrap();
    let (_dictionary, mut child) = raw_long_running_command(&corpus, &["--limit", "100000"]);
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert!(first.contains("\"type\":\"run\""));

    wait_until_parked_on_backpressure(&reader);

    crate::support::signal_child(&child, libc::SIGINT)
        .expect("the parked child must still be alive");

    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).unwrap();
    let status = child.wait().unwrap();
    let mut stdout = first.into_bytes();
    stdout.extend(rest);

    assert_eq!(status.code(), Some(130));
    assert!(!event_types(&parse_jsonl(&stdout)).contains(&"complete"));
}

#[cfg(unix)]
#[test]
fn completion_claim_wins_over_a_signal_observed_after_the_complete_event() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("short.txt");
    std::fs::write(&corpus, "猫。\n").unwrap();
    let (_dictionary, mut child) = raw_long_running_command(&corpus, &[]);
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut captured = Vec::new();

    loop {
        let mut line = String::new();
        assert_ne!(
            reader.read_line(&mut line).unwrap(),
            0,
            "missing complete event"
        );
        let is_complete = line.contains("\"type\":\"complete\"");
        captured.extend_from_slice(line.as_bytes());
        if is_complete {
            break;
        }
    }

    if let Err(error) = crate::support::signal_child(&child, libc::SIGINT) {
        assert_eq!(error, nix::errno::Errno::ESRCH);
    }
    reader.read_to_end(&mut captured).unwrap();
    let status = child.wait().unwrap();
    let mut stderr = Vec::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_end(&mut stderr)
        .unwrap();

    assert_eq!(
        status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&stderr)
    );
    assert_eq!(
        event_types(&parse_jsonl(&captured))
            .into_iter()
            .filter(|event| *event == "complete")
            .count(),
        1
    );
}

/// Two runs of one binary over one input differ **only** in the fields
/// [`lingrep::protocol::query::RUN_VARIANT_FIELDS`] names.
///
/// This is what makes that constant trustworthy rather than merely plausible.
/// Every performance campaign discharges the output-parity requirement by
/// comparing two binaries' streams, and an incomplete list reports a difference
/// that is not there. That is not hypothetical: `elapsed_millis` was found only
/// after a parity comparison had already been misread as a semantic difference,
/// and the check that settled it was running one binary twice — this test.
///
/// The un-normalized comparison is asserted first so the normalized one cannot
/// pass vacuously: `run_id` is fresh per run, so the raw streams always differ.
#[test]
fn two_runs_of_one_binary_differ_only_in_the_named_run_variant_fields() {
    let dictionary = MiniDictionary::new();
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("corpus.txt");
    std::fs::write(&corpus, "猫。\n".repeat(64)).unwrap();
    let patterns = directory.path().join("patterns.lx");
    std::fs::write(&patterns, "pattern cat := [text=猫].\n").unwrap();

    let run = || {
        let output = lingrep_std()
            .args(["--json", "matches", "--dict-path"])
            .arg(dictionary.path())
            .args(["--patterns"])
            .arg(&patterns)
            .arg(&corpus)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        parse_jsonl(&output.stdout)
    };

    let raw_first = run();
    let raw_second = run();
    assert!(
        raw_first.iter().any(|event| event["type"] == "match"),
        "the fixture must publish matches, or parity is asserted over nothing"
    );
    assert!(
        raw_first.iter().any(|event| event["type"] == "complete"),
        "the fixture must complete, or elapsed_millis is never exercised"
    );
    assert_ne!(
        raw_first, raw_second,
        "run_id is fresh per run, so the raw streams must differ"
    );

    let normalize = |events: Vec<Value>| {
        events
            .into_iter()
            .map(|mut event| {
                lingrep::protocol::query::normalize_run_variance(&mut event);
                event
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(normalize(raw_first), normalize(raw_second));
}

/// A label set collapses an *n*-pattern enumeration into one pattern without
/// losing which label matched: the matched label is the dependent capture's
/// own `dep.rel`, so an ordered key reports it. This is the claim the
/// 2026-08-29 design round rests on, end to end through publication.
#[test]
fn a_label_set_reports_which_member_matched_through_an_ordered_key() {
    let input =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ud-en-subtyped-sample.conllu");
    let observed = |labels: &str| {
        let output = lingrep()
            .args([
                "--json",
                "matches",
                "--limit",
                "all",
                "--pattern",
                &format!(
                    "key: [$d.dep.rel]\n\
                     pattern p := (?<h> [upos=VERB]) []* (?<d> [upos=NOUN]) \
                     where $h -[{labels}]-> $d."
                ),
            ])
            .arg(&input)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut keys: Vec<String> = match_events(&output)
            .iter()
            .map(|event| {
                let key = event["data"]["key"].as_array().unwrap();
                assert_eq!(key.len(), 1, "one projection was authored");
                assert_eq!(key[0]["name"], "$d.dep.rel");
                key[0]["value"].as_str().unwrap().to_owned()
            })
            .collect();
        keys.sort();
        keys
    };

    // `obl` and `obl:tmod` are two labels: the wildcard takes the subtyped
    // one only, and the union spelling takes both.
    assert_eq!(observed("obl"), ["obl"]);
    assert_eq!(observed("obl:*"), ["obl:tmod"]);
    assert_eq!(observed("obl|obl:*"), ["obl", "obl:tmod"]);
    // A `@set` term means what the inline spelling means, and the set may be
    // declared after the pattern that references it.
    let named = {
        let output = lingrep()
            .args([
                "--json",
                "matches",
                "--limit",
                "all",
                "--pattern",
                "key: [$d.dep.rel]\n\
                 pattern p := (?<h> [upos=VERB]) []* (?<d> [upos=NOUN]) \
                 where $h -[@OBLIQUE]-> $d.\n\
                 set OBLIQUE := {obl, obl:*}.",
            ])
            .arg(&input)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut keys: Vec<String> = match_events(&output)
            .iter()
            .map(|event| {
                event["data"]["key"][0]["value"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        keys.sort();
        keys
    };
    assert_eq!(named, observed("obl|obl:*"));
}

/// The two refusals a label set adds are invocation errors that say what to
/// change, not silent zero-match catalogs.
#[test]
fn contradictory_and_repeated_label_sets_are_refused_by_name() {
    for (pattern, code) in [
        (
            "pattern p := (?<a> []) (?<c> []) where $a -[obj]-> $c, $a -[obl]-> $c.",
            "WhereContradictoryLabels",
        ),
        (
            "pattern p := (?<a> []) (?<c> []) where $a -[obj|obj]-> $c.",
            "DuplicateRelationLabel",
        ),
        (
            "pattern p := ((?<a> []) | (?<b> [])) where $a -[obj]-> $b.",
            "WhereExclusiveCaptures",
        ),
    ] {
        let output = lingrep()
            .args(["--json", "check", "--pattern", pattern])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{pattern}");
        let reported = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(reported.contains(code), "{pattern}: {reported}");
    }
}

#[test]
fn sparse_sentence_metadata_scopes_cross_prepared_pages_without_changing_counts() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("paged.conllu");
    let mut text = String::new();
    for ordinal in 0..600 {
        if ordinal % 2 == 0 {
            text.push_str(&format!("# newdoc id = d{}\n", ordinal / 2));
        }
        if ordinal % 5 != 0 {
            text.push_str(&format!("# sent_id = s{ordinal}\n"));
        }
        text.push_str(&format!(
            "1\tx{ordinal}\tx{ordinal}\tNOUN\t_\t_\t0\troot\t_\t_\n\n"
        ));
    }
    std::fs::write(&input, text).unwrap();
    let artifact = directory.path().join("paged.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    for clause in [
        "@sentence.sent_id in {s1, s321, s599}",
        "@document.newdoc_id = d1 & @sentence.sent_id != s599",
    ] {
        let mut outputs = Vec::new();
        for prepared in [false, true] {
            let mut command = lingrep();
            command.args([
                "--json",
                "matches",
                "--pattern",
                "n := [upos=NOUN].",
                "--limit",
                "all",
                "--where",
                clause,
            ]);
            if prepared {
                command.arg("--corpus").arg(&artifact);
            } else {
                command.arg(&input);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let surfaces = match_events(&output)
                .iter()
                .map(|event| event["data"]["surface"].clone())
                .collect::<Vec<_>>();
            let records = parse_jsonl(&output.stdout);
            let scope = records
                .iter()
                .find(|record| record["type"] == "complete")
                .unwrap()["data"]["scope"]
                .clone();
            outputs.push((surfaces, scope));
        }
        assert_eq!(outputs[0], outputs[1], "{clause}");
        assert!(!outputs[0].0.is_empty());
    }
}

#[test]
fn source_metadata_projection_remains_joinable_after_scope_and_sampling() {
    let dictionary = MiniDictionary::new();
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("captions.jsonl");
    let documents = (0..40).map(|cue| serde_json::json!({"text":if cue % 4 == 0 {"cat"} else {"猫"}, "metadata":{"video_id":format!("video-{cue}"), "cue_index":cue, "start_ms":0, "empty":"", "flag":false, "channel":if cue % 2 == 0 {"keep"} else {"drop"}, "private":"omit"}}).to_string()).collect::<Vec<_>>().join("\n");
    let documents = documents + "\n";
    std::fs::write(&input, &documents).unwrap();
    let artifact = directory.path().join("captions.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    for mode in ["direct", "prepared", "stdin"] {
        let mut command = lingrep();
        command.args(["--json", "matches"]).args([
            "--pattern",
            "hit := (?<word> []).",
            "--where",
            "@document.channel = keep",
            "--sample",
            "0.5",
            "--sample-seed",
            "7",
            "--limit",
            "all",
        ]);
        for key in [
            "@document.video_id",
            "@document.cue_index",
            "@document.start_ms",
            "@document.empty",
            "@document.flag",
            "@document.missing",
        ] {
            command.args(["--source-metadata", key]);
        }
        if mode == "prepared" {
            command.arg("--corpus").arg(&artifact);
        } else {
            command
                .arg("--dict-path")
                .arg(dictionary.path())
                .arg(&input);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        validate_query_jsonl(&output.stdout).unwrap();
        let records = parse_jsonl(&output.stdout);
        let run = &records
            .iter()
            .find(|record| record["type"] == "run")
            .unwrap()["data"];
        assert_eq!(
            run["published_source_metadata"],
            serde_json::json!([
                "@document.cue_index",
                "@document.empty",
                "@document.flag",
                "@document.missing",
                "@document.start_ms",
                "@document.video_id"
            ])
        );
        let matches = match_events(&output);
        assert!(!matches.is_empty());
        for record in matches {
            let data = &record["data"];
            let metadata = &data["source_metadata"]["document"];
            let cue = metadata["cue_index"].as_u64().unwrap();
            assert_eq!(cue % 2, 0);
            assert_eq!(metadata["video_id"], format!("video-{cue}"));
            assert_eq!(metadata["start_ms"], 0);
            assert_eq!(metadata["empty"], "");
            assert_eq!(metadata["flag"], false);
            assert!(metadata.get("missing").is_none());
            assert!(metadata.get("private").is_none());
            assert_eq!(data["captures"][0]["name"], "word");
        }
    }
}

#[test]
fn a_soranoha_archive_queries_and_publishes_its_catalog_bibliography() {
    let directory = TempDir::new().unwrap();
    let archive = crate::support::soranoha_archive(&directory.path().join("akutagawa.zip"));

    // One author's work, selected by bibliography, publishes the citation
    // fields the catalog carries.
    let output = run_direct_with_pattern(
        &archive,
        "kumo := [text=猫].",
        &[
            "--input-format",
            "soranoha",
            "--where",
            "@document.author = \"芥川 竜之介\"",
            "--source-metadata",
            "@document.identifier",
            "--source-metadata",
            "@document.title",
            "--source-metadata",
            "@document.body_character_count",
            "--source-metadata",
            "@document.release",
            "--limit",
            "all",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    validate_query_jsonl(&output.stdout).unwrap();
    let matches = match_events(&output);
    assert_eq!(matches.len(), 1);
    let metadata = &matches[0]["data"]["source_metadata"]["document"];
    assert_eq!(metadata["identifier"], "000092_000879");
    assert_eq!(metadata["title"], "蜘蛛の糸");
    assert_eq!(metadata["body_character_count"], 7);
    assert_eq!(
        metadata["release"],
        "c373bb085971c6a88d8aa1c164788c53ebf304ab501a6f5188c3077ac5482916"
    );

    // The catalog length is typed as a number, so an ordered comparison
    // selects by it rather than comparing digits as text.
    let output = run_direct_with_pattern(
        &archive,
        "hit := [text=犬].",
        &[
            "--input-format",
            "soranoha",
            "--where",
            "@document.body_character_count < 9",
            "--limit",
            "all",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let matches = match_events(&output);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["data"]["source_name"], "hari.txt");
}

#[test]
fn jsonl_sentence_metadata_scopes_and_projections_agree_for_direct_and_prepared() {
    let dictionary = MiniDictionary::new();
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("sentence-metadata.jsonl");
    let documents = [
        serde_json::json!({"metadata":{"id":"document", "role":"default", "video_id":"v0"}, "sentences":[{"text":"猫", "metadata":{"id":"s0", "role":"hit", "start_ms":0}}, "犬", {"text":"鳥", "id":"s2", "role":"other", "start_ms":20}]}),
        serde_json::json!({"metadata":{"id":"d1", "role":"other", "video_id":"v1"}, "sentences":["猫"]}),
    ];
    std::fs::write(
        &input,
        documents.map(|value| value.to_string()).join("\n") + "\n",
    )
    .unwrap();
    let artifact = directory.path().join("sentence-metadata.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    for (clause, expected) in [
        ("@sentence.id = s0", vec!["猫"]),
        ("@document.id = document", vec!["猫", "犬", "鳥"]),
        ("@document.role = default", vec!["猫", "犬", "鳥"]),
        ("@sentence.role = hit", vec!["猫"]),
        ("@sentence.start_ms >= 0", vec!["猫", "鳥"]),
        ("@sentence.role != hit", vec!["鳥"]),
        ("(@sentence.id = s0 | @document.id = d1)", vec!["猫", "猫"]),
    ] {
        let mut results = Vec::new();
        for prepared in [false, true] {
            let mut command = lingrep();
            command.args([
                "--json",
                "matches",
                "--pattern",
                "hit := (?<word> []).",
                "--where",
                clause,
                "--limit",
                "all",
            ]);
            for key in [
                "@sentence.id",
                "@sentence.role",
                "@sentence.start_ms",
                "@document.video_id",
            ] {
                command.args(["--source-metadata", key]);
            }
            if prepared {
                command.arg("--corpus").arg(&artifact);
            } else {
                command
                    .arg("--dict-path")
                    .arg(dictionary.path())
                    .arg(&input);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{clause}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            validate_query_jsonl(&output.stdout).unwrap();
            let records = parse_jsonl(&output.stdout);
            let matches = match_events(&output);
            assert_eq!(
                matches
                    .iter()
                    .map(|record| record["data"]["surface"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                expected,
                "{clause}"
            );
            let matches = matches
                .iter()
                .map(|record| {
                    (
                        record["data"]["surface"].clone(),
                        record["data"]["source_metadata"].clone(),
                        record["data"]["captures"].clone(),
                    )
                })
                .collect::<Vec<_>>();
            let scope = records
                .iter()
                .find(|record| record["type"] == "complete")
                .unwrap()["data"]["scope"]
                .clone();
            results.push((matches, scope));
        }
        assert_eq!(results[0], results[1], "{clause}");
    }
}

#[test]
fn prepared_metadata_discovery_reports_raw_grains_and_missing_values() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("metadata.conllu");
    std::fs::write(&input, "# newdoc id = document\n# sent_id = first\n1\ta\ta\tNOUN\t_\t_\t0\troot\t_\t_\n\n1\tb\tb\tNOUN\t_\t_\t0\troot\t_\t_\n\n").unwrap();
    let artifact = directory.path().join("metadata.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let output = lingrep()
        .args(["--json", "corpus", "inspect", "--metadata"])
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    let complete = records.last().unwrap();
    let metadata = &complete["data"]["metadata"];
    assert_eq!(metadata["documents"]["units"], 1);
    assert_eq!(metadata["sentences"]["units"], 2);
    assert_eq!(metadata["sentences"]["fields"]["sent_id"]["present"], 1);
    assert_eq!(metadata["sentences"]["fields"]["sent_id"]["missing"], 1);
    assert_eq!(
        metadata["sentences"]["fields"]["sent_id"]["shapes"]["string"],
        1
    );
    assert!(metadata["sentences"]["fields"].get("newdoc_id").is_none());
}

#[test]
fn structural_metadata_has_identical_owner_values_and_scope_counts_in_direct_and_prepared_queries()
{
    let dictionary = MiniDictionary::new();
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("structure.jsonl");
    let value = serde_json::json!({
        "metadata":{"speaker":"Document","year":2026},
        "paragraphs":[
            {"metadata":{"speaker":"A"},"sentences":[{"text":"猫。","metadata":{"sid":"first","speaker":"Sentence"}},{"text":"犬。","metadata":{"sid":"second"}}]},
            {"metadata":{"speaker":"B"},"sentences":[{"text":"鳥。","metadata":{"sid":"third"}}]}
        ],
        "structure":{"observed_kinds":["part","chapter","section","region"],"divisions":[
            {"id":"p","kind":"part","start":0,"end":3,"metadata":{"number":1}},
            {"id":"c","kind":"chapter","parent":"p","start":0,"end":3,"metadata":{"title":"Chapter"}},
            {"id":"results","kind":"section","start":0,"end":2,"metadata":{"role":"results","reviewer":"A"}},
            {"id":"methods-first","kind":"section","start":0,"end":1,"metadata":{"role":"methods","reviewer":"B"}},
            {"id":"methods-second","kind":"section","start":1,"end":2,"metadata":{"role":"methods","reviewer":"A"}},
            {"id":"quote","kind":"region","start":1,"end":3,"metadata":{"role":"quote"}},
            {"id":"empty","kind":"chapter","parent":"c","start":2,"end":2,"metadata":{"title":"Empty"}}
        ]}
    });
    std::fs::write(&input, format!("{value}\n")).unwrap();
    let artifact = directory.path().join("structure.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    for (clause, expected) in [
        (None, vec!["first", "second", "third"]),
        (
            Some("within(section, role=methods & reviewer=A)"),
            vec!["second"],
        ),
        (
            Some("within(section, role=methods) & within(section, reviewer=A)"),
            vec!["first", "second"],
        ),
        (Some("within(paragraph, speaker=B)"), vec!["third"]),
        (
            Some("@document.speaker=Document"),
            vec!["first", "second", "third"],
        ),
        (Some("@sentence.speaker=Document"), vec![]),
        (Some("not within(section, absent=value)"), vec!["third"]),
        (
            Some("within(part, number=1)"),
            vec!["first", "second", "third"],
        ),
        (Some("within(chapter, title=Empty)"), vec![]),
    ] {
        let mut compared = Vec::new();
        for prepared in [false, true] {
            let mut command = lingrep();
            command.args([
                "--json",
                "matches",
                "--pattern",
                "p := ^ []+ $.",
                "--limit",
                "all",
            ]);
            for key in [
                "@document.speaker",
                "@sentence.sid",
                "@sentence.speaker",
                "@division(paragraph).speaker",
                "@division(part).number",
                "@division(section).role",
            ] {
                command.args(["--source-metadata", key]);
            }
            if let Some(clause) = clause {
                command.args(["--where", clause]);
            }
            if prepared {
                command.arg("--corpus").arg(&artifact);
            } else {
                command
                    .arg("--dict-path")
                    .arg(dictionary.path())
                    .arg(&input);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{clause:?} prepared={prepared}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            validate_query_jsonl(&output.stdout).unwrap();
            let records = parse_jsonl(&output.stdout);
            let mut data = Vec::new();
            let mut sids = Vec::new();
            for record in records.iter().filter(|record| record["type"] == "match") {
                let mut matched = record["data"].clone();
                sids.push(
                    matched["source_metadata"]["sentence"]["sid"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                );
                assert_eq!(
                    matched["source_metadata"]["document"]["speaker"],
                    "Document"
                );
                let divisions = matched["source_metadata"]["divisions"].as_array().unwrap();
                assert!(divisions.iter().any(|division| division["kind"] == "part"
                    && division["source_id"] == "p"
                    && division["metadata"]["number"] == 1));
                matched
                    .as_object_mut()
                    .unwrap()
                    .remove("corpus_sentence_ordinal");
                matched
                    .as_object_mut()
                    .unwrap()
                    .remove("document_sentence_ordinal");
                data.push(matched);
            }
            assert_eq!(sids, expected, "{clause:?}");
            let mut scope = records
                .iter()
                .find(|record| record["type"] == "complete")
                .unwrap()["data"]["scope"]
                .clone();
            if let Some(scope) = scope.as_object_mut() {
                scope.remove("basis");
            }
            compared.push((data, scope));
        }
        assert_eq!(compared[0], compared[1], "{clause:?}");
    }
    let inspected = lingrep()
        .args(["--json", "corpus", "inspect", "--metadata", "--verify"])
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(
        inspected.status.success(),
        "{}",
        String::from_utf8_lossy(&inspected.stderr)
    );
    let records = parse_jsonl(&inspected.stdout);
    let divisions = &records.last().unwrap()["data"]["metadata"]["divisions"];
    assert_eq!(divisions["paragraph"]["units"], 2);
    assert_eq!(divisions["section"]["units"], 3);
    assert_eq!(divisions["chapter"]["units"], 2);
    assert_eq!(divisions["chapter"]["empty_units"], 1);
    assert_eq!(divisions["paragraph"]["fields"]["speaker"]["present"], 2);
    assert_eq!(divisions["paragraph"]["fields"]["speaker"]["missing"], 0);
}

#[test]
fn source_offsets_are_identical_when_prepared() {
    // The default admits the source unchanged, so the decomposed は and U+3099
    // are two code points of the five the span covers.
    let dictionary = MiniDictionary::new();
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("offsets.jsonl");
    std::fs::write(
        &input,
        serde_json::json!({"sentences": ["は\u{3099} 猫😀"]}).to_string(),
    )
    .unwrap();
    let artifact = directory.path().join("offsets.lingcorpus");
    let pattern = "p := ^ (?<whole> []+) $.";
    let direct = lingrep()
        .args(["--json", "matches", "--dict-path"])
        .arg(dictionary.path())
        .args(["--pattern", pattern, "--limit", "all"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let prepared = crate::support::lingrep_without_dictionary()
        .args(["--json", "matches", "--corpus"])
        .arg(&artifact)
        .args(["--pattern", pattern, "--limit", "all"])
        .output()
        .unwrap();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let matches = match_events(&direct);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches, match_events(&prepared));
    let data = &matches[0]["data"];
    assert_eq!(data["char_span"], serde_json::json!({"start":0,"end":5}));
    assert_eq!(data["captures"][0]["char_span"], data["char_span"]);
}

#[test]
fn prepared_multiword_offsets_preserve_enclosures_and_sentence_wide_absence() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("mwt.conllu");
    let rows = "1-2\tcan't\t_\t_\t_\t_\t_\t_\t_\t_\n1\tca\tcan\tAUX\t_\t_\t3\taux\t_\t_\n2\tn't\tnot\tPART\t_\t_\t3\tadvmod\t_\tSpaceAfter=No\n3\tgo\tgo\tVERB\t_\t_\t0\troot\t_\t_\n\n";
    std::fs::write(&input, format!("# text = can't go\n{rows}{rows}# text = mismatch\n1\tword\tword\tNOUN\t_\t_\t0\troot\t_\t_\n\n")).unwrap();
    let artifact = directory.path().join("mwt.lingcorpus");
    let pattern = "p := (?<word> []).";
    let direct = crate::support::lingrep_without_dictionary()
        .args(["--json", "matches", "--pattern", pattern, "--limit", "all"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );
    let built = crate::support::lingrep_without_dictionary()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let prepared = crate::support::lingrep_without_dictionary()
        .args(["--json", "matches", "--corpus"])
        .arg(&artifact)
        .args(["--pattern", pattern, "--limit", "all"])
        .output()
        .unwrap();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let matches = match_events(&direct);
    assert_eq!(matches, match_events(&prepared));
    assert_eq!(matches.len(), 7);
    for (index, matched) in matches.iter().enumerate().take(6) {
        let expected = if index % 3 == 2 {
            serde_json::json!({"start":6,"end":8})
        } else {
            serde_json::json!({"start":0,"end":5})
        };
        assert_eq!(matched["data"]["char_span"], expected);
        assert_eq!(matched["data"]["captures"][0]["char_span"], expected);
    }
    assert!(matches[6]["data"]["char_span"].is_null());
    for output in [&direct, &prepared] {
        let complete = parse_jsonl(&output.stdout).pop().unwrap();
        assert_eq!(complete["data"]["counters"]["offsets_omitted"], 1);
    }
    let summarize = lingrep()
        .args([
            "summarize",
            "--pattern",
            "phrase := [] [] [].",
            "--json",
            "--corpus",
        ])
        .arg(&artifact)
        .output()
        .unwrap();
    crate::support::assert_success(&summarize);
    let rows: Vec<_> = parse_jsonl(&summarize.stdout)
        .into_iter()
        .filter(|event| event["type"] == "summary")
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["data"]["group"]["value"], "can't go");
    assert_eq!(rows[0]["data"]["count"], 2);
}

#[test]
fn tei_annotations_preserve_soranoha_plaintext_matches_and_prepared_records() {
    use std::io::Write;
    let directory = TempDir::new().unwrap();
    let dictionary = MiniDictionary::new();
    let plain = crate::support::soranoha_archive(&directory.path().join("plain.zip"));
    let archive = directory.path().join("tei.zip");
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
    let catalog = crate::support::SORANOHA_CATALOG.replace(".txt", ".xml");
    writer
        .start_file("catalog.csv", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(catalog.as_bytes()).unwrap();
    for (name, id, body) in [
        (
            "kumo.xml",
            "000092_000879",
            "<p><ruby source='#source-cat'><rb>猫</rb><rt>ねこ</rt></ruby>が<hi rend='bouten'>文</hi>を鳴く。</p>",
        ),
        (
            "hari.xml",
            "000013_000879",
            "<p>犬が<choice><orig>眠る</orig><corr>走る</corr></choice>。</p>",
        ),
    ] {
        let xml = format!(
            "<TEI xmlns='http://www.tei-c.org/ns/1.0' xmlns:snh='https://w3id.org/soranoha/ns/tei' snh:vocab-version='3'><teiHeader><fileDesc><publicationStmt><idno type='soranoha-work-identifier'>{id}</idno></publicationStmt></fileDesc></teiHeader><text><body>{body}</body></text></TEI>"
        );
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(xml.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
    let artifact = directory.path().join("tei.lingcorpus");
    let build = lingrep()
        .args([
            "corpus",
            "build",
            "--input-format",
            "soranoha-tei",
            "--dict-path",
        ])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&archive)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    for (query, expected) in [
        ("[tei.ruby has ねこ]", "猫"),
        ("[tei.element has hi]", "文"),
        ("[tei.rend has bouten]", "文"),
        ("[tei.source has \\u0023source-cat]", "猫"),
    ] {
        let pattern = format!("p := (?<word> {query}).");
        let mut results = Vec::new();
        for prepared in [false, true] {
            let mut command = lingrep();
            command.args([
                "--json",
                "matches",
                "--pattern",
                &pattern,
                "--limit",
                "all",
                "--source-metadata",
                "@document.identifier",
            ]);
            if prepared {
                command.arg("--corpus").arg(&artifact);
            } else {
                command
                    .args(["--input-format", "soranoha-tei", "--dict-path"])
                    .arg(dictionary.path())
                    .arg(&archive);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{query}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                !String::from_utf8_lossy(&output.stderr).contains("featurization_policy_mismatch")
            );
            validate_query_jsonl(&output.stdout).unwrap();
            let records = match_events(&output)
                .into_iter()
                .map(|v| v["data"].clone())
                .collect::<Vec<_>>();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0]["surface"], expected);
            assert_eq!(
                records[0]["char_span"],
                serde_json::json!({"start":if expected=="文" {2}else{0},"end":if expected=="文" {3}else{1}})
            );
            results.push(records);
        }
        assert_eq!(results[0], results[1], "{query}");
    }
    let mut results = Vec::new();
    for (format, path) in [("soranoha", &plain), ("soranoha-tei", &archive)] {
        let output = run_direct_with_pattern(
            path,
            "p := (?<word> []).",
            &["--input-format", format, "--limit", "all"],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let records = match_events(&output)
            .into_iter()
            .map(|v| {
                let mut data = v["data"].clone();
                data["source_name"] = data["source_name"]
                    .as_str()
                    .unwrap()
                    .replace(".xml", ".txt")
                    .into();
                data
            })
            .collect::<Vec<_>>();
        results.push(records);
    }
    assert_eq!(results[0], results[1]);
}

#[test]
fn standalone_tei_directory_preserves_generic_block_and_ruby_queries() {
    let directory = TempDir::new().unwrap();
    let root = directory.path().join("works");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.xml"),"<TEI xmlns='http://www.tei-c.org/ns/1.0'><teiHeader><fileDesc><titleStmt><title>独立資料</title></titleStmt></fileDesc></teiHeader><text><body><p><ruby><rb>入学試験</rb><rt>にゅうがくしけん</rt></ruby></p></body></text></TEI>").unwrap();
    std::fs::write(root.join("b.XML"),"<t:TEI xmlns:t='http://www.tei-c.org/ns/1.0'><t:text><t:body><t:ab>猫<t:l>犬</t:l></t:ab></t:body></t:text></t:TEI>").unwrap();
    std::fs::write(root.join("ignored.txt"), "猫").unwrap();
    let output = run_direct_with_pattern(
        &root,
        "p := (?<word> [tei.ruby has にゅうがくしけん]).",
        &[
            "--input-format",
            "tei",
            "--limit",
            "all",
            "--source-metadata",
            "@document.title",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = match_events(&output);
    assert_eq!(
        records.len(),
        1,
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(records[0]["data"]["surface"], "入学試験");
    assert_eq!(
        records[0]["data"]["source_metadata"]["document"]["title"],
        "独立資料"
    );
    let output = run_direct_with_pattern(
        &root,
        "p := (?<word> [text in {猫,犬}]).",
        &["--input-format", "tei", "--limit", "all"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = match_events(&output);
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["data"]["corpus_sentence_ordinal"], 1);
    assert_eq!(records[1]["data"]["corpus_sentence_ordinal"], 2);
}

#[test]
fn direct_and_prepared_outputs_distinguish_spaced_surface_groups() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("words.conllu");
    let artifact = directory.path().join("words.lingcorpus");
    let sentence = |misc| {
        format!(
            "1\tNHK\t_\tPROPN\t_\t_\t0\troot\t_\t{misc}\n2\tnews\t_\tNOUN\t_\t_\t1\tdep\t_\t_\n\n"
        )
    };
    std::fs::write(&input, sentence("_") + &sentence("SpaceAfter=No")).unwrap();
    let build = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );

    for prepared in [false, true] {
        let query = |format: &str, command: &str| {
            let mut cmd = lingrep();
            cmd.args([command, format, "--pattern", "p := (?<both> [] [])."]);
            if prepared {
                cmd.arg("--corpus").arg(&artifact);
            } else {
                cmd.arg(&input);
            }
            let output = cmd.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output
        };
        let events = match_events(&query("--json", "matches"));
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["data"]["surface"], "NHK news");
        assert_eq!(events[1]["data"]["surface"], "NHKnews");
        let tsv = String::from_utf8(query("--tsv", "matches").stdout).unwrap();
        let surfaces: Vec<_> = tsv
            .lines()
            .map(|row| row.split('\t').nth(9).unwrap())
            .collect();
        assert_eq!(surfaces, ["NHK news", "NHKnews"]);
        let groups: Vec<_> = parse_jsonl(&query("--json", "summarize").stdout)
            .into_iter()
            .filter(|event| event["type"] == "summary")
            .map(|event| {
                (
                    event["data"]["group"]["value"].clone(),
                    event["data"]["count"].clone(),
                )
            })
            .collect();
        assert_eq!(
            groups,
            [
                (Value::from("NHK news"), Value::from(1)),
                (Value::from("NHKnews"), Value::from(1))
            ]
        );
    }
}

#[test]
fn a_declared_text_gives_the_spacing_the_rows_omit() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("unmarked.conllu");
    // No row carries `SpaceAfter=No`, although the text has no space before
    // the comma.
    std::fs::write(&input, "# text = Hi, you\n1\tHi\t_\tX\t_\t_\t0\troot\t_\t_\n2\t,\t_\tX\t_\t_\t1\tdep\t_\t_\n3\tyou\t_\tX\t_\t_\t1\tdep\t_\t_\n\n").unwrap();
    let run = |command: &str| {
        let output = lingrep()
            .args([command, "--json", "--pattern", "p := [] []."])
            .arg(&input)
            .output()
            .unwrap();
        crate::support::assert_success(&output);
        output
    };
    let matches = match_events(&run("matches"));
    assert_eq!(matches[0]["data"]["surface"], "Hi,");
    assert_eq!(
        matches[0]["data"]["char_span"],
        serde_json::json!({"start":0,"end":3})
    );
    let groups: Vec<_> = parse_jsonl(&run("summarize").stdout)
        .into_iter()
        .filter(|event| event["type"] == "summary")
        .map(|event| event["data"]["group"]["value"].clone())
        .collect();
    assert_eq!(groups, [", you", "Hi,"]);
}

#[test]
fn a_surface_key_requires_alignment_only_between_tokens() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("unaligned.conllu");
    let artifact = directory.path().join("words.lingcorpus");
    let table = directory.path().join("words.lingtable");
    std::fs::write(&input, "# text = mismatch\n1\tNHK\t_\tPROPN\t_\t_\t0\troot\t_\t_\n2\tnews\t_\tNOUN\t_\t_\t1\tdep\t_\t_\n\n").unwrap();
    let build = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(input)
        .output()
        .unwrap();
    crate::support::assert_success(&build);
    let run = |args: &[&str]| {
        lingrep()
            .args(args)
            .arg("--corpus")
            .arg(&artifact)
            .output()
            .unwrap()
    };
    let output = run(&["matches", "--json", "--pattern", "p := [] []."]);
    crate::support::assert_success(&output);
    let events = match_events(&output);
    assert_eq!(events[0]["data"]["surface"], "NHKnews");
    assert!(events[0]["data"]["char_span"].is_null());
    crate::support::assert_success(&run(&["summarize", "--pattern", "p := []."]));
    let refused = run(&[
        "summarize",
        "--json",
        "--pattern",
        "p := [] [].",
        "--write-table",
        table.to_str().unwrap(),
    ]);
    assert!(!refused.status.success());
    let diagnostic = assert_post_run_diagnostic(&refused, "missing_surface_offsets", "matching");
    assert_eq!(diagnostic["data"]["location"]["token_index"], 1);
    assert!(!table.exists());
}

#[test]
fn conllu_native_phrase_edges_survive_preparation_without_word_dependencies() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("native.conllu");
    std::fs::write(
        &input,
        concat!(
            "# lingrep_spans = [{\"kind\":\"bunsetsu\",\"start\":0,\"end\":2,\"head\":0,\"governor\":1},",
            "{\"kind\":\"bunsetsu\",\"start\":2,\"end\":3,\"head\":2},",
            "{\"kind\":\"knp.base_phrase\",\"start\":0,\"end\":3}]\n",
            "1\t猫\t猫\t_\t名詞\t_\t_\t_\t_\tSpaceAfter=No\n",
            "2\tが\tが\t_\t助詞\t_\t_\t_\t_\tSpaceAfter=No\n",
            "3\t寝る\t寝る\t_\t動詞\t_\t_\t_\t_\tSpaceAfter=No\n\n",
        ),
    )
    .unwrap();
    let pattern =
        "p := (?<d> [text=猫]) [] (?<g> [text=寝る]) where span(bunsetsu, $g.head -> $d.head).";
    let query = |prepared: Option<&Path>| {
        let mut command = lingrep();
        command.args(["--json", "matches", "--pattern", pattern, "--limit", "all"]);
        if let Some(artifact) = prepared {
            command.arg("--corpus").arg(artifact);
        } else {
            command.arg(&input);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        match_events(&output)
    };
    let direct = query(None);
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0]["data"]["surface"], "猫が寝る");

    let artifact = directory.path().join("native.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    assert_eq!(query(Some(&artifact)), direct);

    let exported = lingrep()
        .args(["tokenize", "--output-format", "conllu", "--corpus"])
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(exported.status.success());
    std::fs::write(&input, exported.stdout).unwrap();
    assert_eq!(query(None), direct);
}

#[test]
fn native_document_relations_resolve_in_both_directions_inside_the_artifact() {
    use lingrep_core::corpus::document_relations::{RelationLayer, RelationTarget};

    let directory = TempDir::new().unwrap();
    let input = directory.path().join("relations.conllu");
    let corpus = concat!(
        "# sent_id = first\n",
        r#"# lingrep_spans = [{"kind":"knp.base_phrase","start":0,"end":1,"head":0},{"kind":"knp.clause","start":0,"end":2}]"#,
        "\n",
        r#"# lingrep_relations = {"version":1,"edges":["#,
        r#"{"layer":"pas","label":"ヲ","source_span":0,"target":{"kind":"span","sentence":"second","span":0}},"#,
        r#"{"layer":"pas","label":"ヲ","source_span":0,"target":{"kind":"span","sentence":"second","span":0},"argument_type":"O"},"#,
        r#"{"layer":"pas","label":"ガ","source_span":0,"target":{"kind":"referent","referent":"著者"}},"#,
        r#"{"layer":"pas","label":"ニ","source_span":0,"target":{"kind":"unresolved","reference":"missing/0"}},"#,
        r#"{"layer":"bridging","label":"ノ","source_span":0,"target":{"kind":"span","sentence":"second","span":0}},"#,
        r#"{"layer":"coreference","label":"=","source_span":0,"target":{"kind":"span","sentence":"second","span":0}},"#,
        r#"{"layer":"discourse","label":"原因・理由","source_span":1,"target":{"kind":"span","sentence":"second","span":1},"explicit":true}]}"#,
        "\n",
        "1\t読む\t読む\t_\t_\t_\t_\t_\t_\tSpaceAfter=No\n",
        "2\t。\t。\t_\t_\t_\t_\t_\t_\t_\n\n",
        "# sent_id = second\n",
        r#"# lingrep_spans = [{"kind":"knp.base_phrase","start":0,"end":1,"head":0},{"kind":"knp.clause","start":0,"end":1}]"#,
        "\n",
        r#"# lingrep_relations = {"version":1,"observed":["pas"],"edges":[]}"#,
        "\n",
        "1\t本\t本\t_\t_\t_\t_\t_\t_\t_\n\n",
        "# sent_id = third\n",
        "1\t走る\t走る\t_\t_\t_\t_\t_\t_\t_\n\n",
    );
    std::fs::write(&input, corpus).unwrap();
    let output = directory.path().join("relations.lingcorpus");
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&output)
        .arg(&input)
        .assert()
        .success();

    let artifact = lingrep_corpus::CorpusArtifact::open(&output).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let view = artifact.provenance_view().await.unwrap();
        assert_eq!(
            view.relation_observation(1).await.unwrap(),
            Some(vec![RelationLayer::Pas])
        );
        assert_eq!(view.relation_observation(2).await.unwrap(), None);
        let from = view.adjacent_relations(0, 7).await.unwrap();
        let into = view.adjacent_relations(1, 5).await.unwrap();
        assert_eq!(from.len(), 7);
        assert_eq!(into, [&from[..2], &from[4..]].concat());
        assert_eq!(from[0].target_sentence, Some(1));
        assert_eq!(from[2].target_sentence, None);
        assert!(matches!(
            &from[2].annotation.target,
            RelationTarget::Referent { referent } if referent == "著者"
        ));
        assert!(view.adjacent_relations(0, 1).await.is_err());
    });

    let patterns = directory.path().join("relations.lx");
    std::fs::write(
        &patterns,
        r#"
object := (?<p> [lemma=読む] []?) where relation(pas, $p.whole -["ヲ"]-> _).
argument := (?<a> [text=本]) where relation(pas, _ -["ヲ"]-> $a.whole).
bridge := (?<p> [lemma=読む]) where relation(bridging, $p.head -["ノ"]-> _).
coref := (?<a> [text=本]) where relation(coreference, _ -["="]-> $a.head).
discourse := (?<d> [lemma=読む] []) where relation(discourse, $d.whole -[*]-> _).
external := (?<p> [lemma=読む]) where relation(pas, $p.head -["ガ"]-> (?<author> [])).
unresolved := (?<p> [lemma=読む]) where relation(pas, $p.head -["ニ"]-> _).
endpoint := (?<p> [lemma=読む]) where relation(pas, $p.head -["ヲ"]-> (?<argument> [])).
edge := (?<p> [lemma=読む]) where relation(pas, $p.head -["ヲ" as $case]-> (?<argument> [])).
"#,
    )
    .unwrap();
    let query = |prepared: bool, scope: Option<&str>| {
        let mut cmd = lingrep();
        cmd.args(["--json", "matches", "--patterns"]).arg(&patterns);
        if let Some(scope) = scope {
            cmd.args(["--where", scope]);
        }
        if prepared {
            cmd.arg("--corpus").arg(&output);
        } else {
            cmd.arg(&input);
        }
        let result = cmd.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        match_events(&result)
    };
    let matches = query(true, None);
    assert_eq!(matches, query(false, None));
    let matched = |pattern: &str| {
        matches
            .iter()
            .filter(|event| event["data"]["pattern"] == pattern)
            .map(|event| &event["data"])
            .collect::<Vec<_>>()
    };
    assert_eq!(matches.len(), 9);
    assert_eq!(matched("object")[0]["surface"], "読む");
    assert_eq!(matched("argument")[0]["surface"], "本");
    assert_eq!(matched("bridge")[0]["surface"], "読む");
    assert_eq!(matched("coref")[0]["surface"], "本");
    assert_eq!(matched("discourse")[0]["surface"], "読む。");
    assert_eq!(
        matched("external")[0]["graph_bindings"][0]["value"]["endpoint"]["referent"],
        "著者"
    );
    assert!(matched("unresolved").is_empty());
    assert_eq!(matched("endpoint").len(), 1);
    let edges = matched("edge");
    assert_eq!(edges.len(), 2);
    let bindings = edges[0]["graph_bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 2);
    assert_eq!(bindings[0]["name"], "argument");
    assert_eq!(bindings[0]["value"]["endpoint"]["sentence_ordinal"], 1);
    assert_eq!(bindings[1]["name"], "case");
    assert_eq!(bindings[1]["value"]["edge"]["label"], "ヲ");
    assert_ne!(
        bindings[1]["value"]["edge"]["edge_ordinal"],
        edges[1]["graph_bindings"][1]["value"]["edge"]["edge_ordinal"]
    );
    assert_eq!(
        edges[1]["graph_bindings"][1]["value"]["edge"]["argument_type"],
        "O"
    );
    let scoped = query(true, Some("@sentence.sent_id = first"));
    assert_eq!(scoped, query(false, Some("@sentence.sent_id = first")));
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["data"]["pattern"], "external");

    let relation_comments = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .lines()
            .filter_map(|line| line.strip_prefix("# lingrep_relations = "))
            .map(|value| serde_json::from_str::<serde_json::Value>(value).unwrap())
            .collect::<Vec<_>>()
    };
    for prepared in [false, true] {
        std::fs::write(&input, corpus).unwrap();
        let mut export = lingrep();
        export.args(["tokenize", "--output-format", "conllu"]);
        if prepared {
            export.arg("--corpus").arg(&output);
        } else {
            export.arg(&input);
        }
        let exported = export.output().unwrap();
        assert!(
            exported.status.success(),
            "{}",
            String::from_utf8_lossy(&exported.stderr)
        );
        assert_eq!(
            relation_comments(&exported.stdout),
            relation_comments(corpus.as_bytes())
        );
        std::fs::write(&input, exported.stdout).unwrap();
        assert_eq!(matches, query(false, None));
    }

    for (limit, expected) in [("1", scoped.as_slice()), ("2", matches.as_slice())] {
        for prepared in [false, true] {
            std::fs::write(&input, corpus).unwrap();
            let mut export = lingrep();
            export.args(["tokenize", "--output-format", "conllu", "--limit", limit]);
            if prepared {
                export.arg("--corpus").arg(&output);
            } else {
                export.arg(&input);
            }
            let exported = export.output().unwrap();
            assert!(
                exported.status.success(),
                "{}",
                String::from_utf8_lossy(&exported.stderr)
            );
            let comments = relation_comments(&exported.stdout);
            if limit == "1" {
                assert_eq!(
                    comments[0]["edges"][0]["target"],
                    serde_json::json!({"kind": "excluded_span", "sentence": "second", "span": 0})
                );
            } else {
                assert_eq!(comments, relation_comments(corpus.as_bytes()));
            }
            std::fs::write(&input, exported.stdout).unwrap();
            assert_eq!(expected, query(false, None));
        }
    }

    let rejected = directory.path().join("rejected.lingcorpus");
    std::fs::write(
        &input,
        corpus.replace(r#""sentence":"second""#, r#""sentence":"missing""#),
    )
    .unwrap();
    let build = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&rejected)
        .arg(&input)
        .output()
        .unwrap();
    assert!(!build.status.success());
    assert!(String::from_utf8_lossy(&build.stderr).contains("unresolved relation"));
    assert!(!rejected.exists());
}

#[test]
fn native_annotation_predicates_share_span_edge_and_reading_witnesses() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("annotations.conllu");
    let corpus = concat!(
        "# sent_id = s1\n",
        r#"# lingrep_spans = [{"kind":"bunsetsu","start":0,"end":1,"head":0,"governor":1,"annotations":{"dependency_type":"P","features":["並列"],"memo":"係り先"}},{"kind":"bunsetsu","start":1,"end":2,"head":1},{"kind":"knp.base_phrase","start":1,"end":2,"head":1,"annotations":{"case_frame":"読む/よむ:動1","unfilled_cases":["ニ"]}},{"kind":"bunsetsu","start":0,"end":1,"head":0,"annotations":{"memo":"別"}},{"kind":"ner","start":0,"end":1,"label":"PERSON"}]"#,
        "\n",
        r#"# lingrep_relations = {"version":1,"edges":[{"layer":"pas","label":"ヲ","source_span":2,"target":{"kind":"referent","referent":"著者"},"argument_type":"O","optional":false},{"layer":"pas","label":"ヲ","source_span":2,"target":{"kind":"referent","referent":"著者"},"argument_type":"C"}]}"#,
        "\n",
        "1\t来た\t来る\t_\t動詞\t_\t_\t_\t_\t",
        r#"knp.alternate={"lemma":"北","juman.posid":"6"}|knp.alternate={"lemma":"着く","juman.posid":"2"}|knp.alternate={"lemma":"北","juman.posid":"6","juman.reading":"ほく"}|juman.posid=2|juman.semantics=NIL|knp.feature=用言"#,
        "\n2\t読む\t読む\t_\t動詞\t_\t_\t_\t_\t_\n\n",
    );
    std::fs::write(&input, corpus).unwrap();
    let patterns = directory.path().join("annotations.lx");
    std::fs::write(&patterns, r#"
parallel := (?<d> []) (?<h> []) where span(bunsetsu, $h.head -["P"]-> $d.head[feature="並列" & memo="係り先"]).
wrong_span := (?<d> []) where span(bunsetsu, $d.head[feature="並列" & memo="別"]).
unfilled := (?<p> [lemma=読む]) where span(knp.base_phrase, $p.head[case_frame="読む/よむ:動1" & unfilled_case="ニ"]).
person := (?<word> []) where span(ner, $word.whole@PERSON).
wrong_link := (?<d> []) (?<h> []) where span(bunsetsu, $h.head -["D"]-> $d.head).
omitted := (?<p> [lemma=読む]) where relation(pas, $p.head -["ヲ" & argument_type=O & optional=false as $edge]-> _).
wrong_edge := (?<p> [lemma=読む]) where relation(pas, $p.head -["ヲ" & argument_type=O & argument_type=C]-> _).
alternate_noun := (?<w> [lemma=来る]) where alternate($w, [lemma="北" & juman.posid=6]).
crossed_readings := (?<w> []) where alternate($w, [lemma="北" & juman.posid=2]).
selected_reading := [lemma=来る & juman.posid=2 & juman.semantics=NIL & knp.feature has 用言].
"#).unwrap();
    let artifact = directory.path().join("annotated.lingcorpus");
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .assert()
        .success();
    let query = |prepared: bool| {
        let mut command = lingrep();
        command
            .args(["--json", "matches", "--patterns"])
            .arg(&patterns);
        if prepared {
            command.arg("--corpus").arg(&artifact);
        } else {
            command.arg(&input);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        match_events(&output)
    };
    let direct = query(false);
    assert_eq!(direct, query(true));
    let actual: std::collections::BTreeSet<_> = direct
        .iter()
        .map(|event| event["data"]["pattern"].as_str().unwrap())
        .collect();
    assert_eq!(
        actual,
        [
            "alternate_noun",
            "omitted",
            "parallel",
            "person",
            "selected_reading",
            "unfilled"
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(direct.len(), 6);
    let omitted = direct
        .iter()
        .find(|event| event["data"]["pattern"] == "omitted")
        .unwrap();
    assert_eq!(
        omitted["data"]["graph_bindings"][0]["value"]["edge"]["argument_type"],
        "O"
    );
    let exported = lingrep()
        .args(["tokenize", "--output-format", "conllu", "--corpus"])
        .arg(&artifact)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    std::fs::write(&input, exported).unwrap();
    assert_eq!(direct, query(false));
}

#[test]
fn native_shared_entities_find_transitive_peers_and_respect_scope() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("mentions.conllu");
    let output = directory.path().join("mentions.lingcorpus");
    let patterns = directory.path().join("mentions.lx");
    let mut input_text = String::new();
    for (id, entity, kind, edges) in [
        ("a", 1, "identity", "[]"),
        (
            "b",
            1,
            "identity",
            r#"[{"layer":"coreference","label":"=","source_span":0,"target":{"kind":"span","sentence":"a","span":0}}]"#,
        ),
        (
            "c",
            1,
            "identity",
            r#"[{"layer":"coreference","label":"=","source_span":0,"target":{"kind":"span","sentence":"b","span":0}}]"#,
        ),
        ("d", 1, "nonidentical", "[]"),
        ("e", 2, "identity", "[]"),
    ] {
        input_text.push_str(&format!(
            concat!(
                "# sent_id = {}\n",
                r#"# lingrep_spans = [{{"kind":"knp.base_phrase","start":0,"end":1,"head":0}}]"#,
                "\n",
                r#"# lingrep_relations = {{"version":1,"edges":{},"entities":[{{"entity":{},"span":0,"membership":"{}"}}]}}"#,
                "\n1\t{}\t_\t_\t_\t_\t_\t_\t_\t_\n\n",
            ),
            id, edges, entity, kind, id,
        ));
    }
    input_text.push_str(concat!(
        "# newdoc id = other\n# sent_id = c\n",
        r#"# lingrep_spans = [{"kind":"knp.base_phrase","start":0,"end":1,"head":0}]"#,
        "\n",
        r#"# lingrep_relations = {"version":1,"edges":[],"entities":[{"entity":1,"span":0,"membership":"identity"}]}"#,
        "\n1\tz\t_\t_\t_\t_\t_\t_\t_\t_\n\n",
    ));
    std::fs::write(&input, input_text).unwrap();
    std::fs::write(&patterns, concat!(
        "same := (?<a> [text=a]) where same_entity($a.head, (?<peer> [])).\n",
        "related := (?<a> [text=a]) where same_entity($a.head, (?<peer> []), membership=nonidentical).\n",
        "direct := (?<a> [text=a]) where relation(coreference, _ -[\"=\"]-> $a.head).\n",
    )).unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&output)
        .arg(&input)
        .assert()
        .success();
    let query = |prepared: bool, scope: Option<&str>| {
        let mut cmd = lingrep();
        cmd.args(["--json", "matches", "--patterns"]).arg(&patterns);
        if let Some(scope) = scope {
            cmd.args(["--where", scope]);
        }
        if prepared {
            cmd.arg("--corpus").arg(&output);
        } else {
            cmd.arg(&input);
        }
        match_events(&cmd.assert().success().get_output().clone())
    };
    let direct = query(false, None);
    assert_eq!(direct, query(true, None));
    let exported = lingrep()
        .args(["tokenize", "--output-format", "conllu", "--corpus"])
        .arg(&output)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    std::fs::write(&input, exported).unwrap();
    assert_eq!(direct, query(false, None));
    let matches_for = |name: &str| {
        direct
            .iter()
            .filter(|event| event["data"]["pattern"] == name)
            .collect::<Vec<_>>()
    };
    assert_eq!(matches_for("direct").len(), 1);
    let peers = |name: &str| {
        matches_for(name)
            .iter()
            .map(|event| {
                event["data"]["graph_bindings"][0]["value"]["endpoint"]["sentence_ordinal"]
                    .as_u64()
                    .unwrap()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(peers("same"), [1, 2]);
    assert_eq!(peers("related"), [3]);
    let scope = Some("@sentence.sent_id in {a, c}");
    let scoped = query(false, scope);
    assert_eq!(scoped, query(true, scope));
    assert_eq!(scoped.len(), 1);
    assert_eq!(
        scoped[0]["data"]["graph_bindings"][0]["value"]["endpoint"]["sentence_ordinal"],
        2
    );
}

#[test]
fn document_link_capacity_counts_only_admitted_peers() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("mentions.conllu");
    let output = directory.path().join("mentions.lingcorpus");
    let patterns = directory.path().join("mentions.lx");
    let mut corpus = String::new();
    for ordinal in 0..4098 {
        let id = if ordinal == 0 {
            "anchor".into()
        } else {
            format!("peer{ordinal}")
        };
        let edges = if ordinal == 0 {
            "[]"
        } else {
            r#"[{"layer":"coreference","label":"=","source_span":0,"target":{"kind":"span","sentence":"anchor","span":0}}]"#
        };
        corpus.push_str(&format!(
            concat!(
                "# sent_id = {}\n",
                r#"# lingrep_spans = [{{"kind":"knp.base_phrase","start":0,"end":1,"head":0}}]"#,
                "\n",
                r#"# lingrep_relations = {{"version":1,"edges":{},"entities":[{{"entity":1,"span":0,"membership":"identity"}}]}}"#,
                "\n1\t{}\t_\t_\t_\t_\t_\t_\t_\t_\n\n",
            ),
            id, edges, id,
        ));
    }
    std::fs::write(&input, corpus).unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&output)
        .arg(&input)
        .assert()
        .success();

    for (clause, kind) in [
        ("same_entity($a.head, (?<peer> []))", "entity peer"),
        (
            r#"relation(coreference, (?<peer> []) -["="]-> $a.head)"#,
            "relation",
        ),
    ] {
        std::fs::write(
            &patterns,
            format!("link := (?<a> [text=anchor]) where {clause}.\n"),
        )
        .unwrap();
        let query = |prepared, scoped| {
            let mut cmd = lingrep();
            cmd.args(["--json", "matches", "--patterns"]).arg(&patterns);
            if scoped {
                cmd.args(["--where", "@sentence.sent_id in {anchor, peer1}"]);
            }
            if prepared {
                cmd.arg("--corpus").arg(&output);
            } else {
                cmd.arg(&input);
            }
            cmd
        };
        let direct = query(false, true).assert().success();
        let prepared = query(true, true).assert().success();
        let matches = match_events(direct.get_output());
        assert_eq!(matches, match_events(prepared.get_output()));
        assert_eq!(matches.len(), 1);
        assert_eq!(
            matches[0]["data"]["graph_bindings"][0]["value"]["endpoint"],
            serde_json::json!({"kind": "span", "sentence_ordinal": 1, "span_id": 0})
        );
        let failure = query(true, false).assert().failure();
        let diagnostic = parse_jsonl(&failure.get_output().stderr);
        let message = diagnostic[0]["data"]["message"].as_str().unwrap();
        assert!(message.contains(&format!("exceeds the limit of 4096 admitted {kind}")));
        assert!(!message.contains("invalid provenance.sqlite"));
    }
}

#[test]
fn limited_conllu_export_of_a_small_prefix_uses_no_temporary_storage() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("plain.conllu");
    let output = directory.path().join("plain.lingcorpus");
    std::fs::write(
        &input,
        concat!(
            "# sent_id = a\n1\ta\t_\t_\t_\t_\t_\t_\t_\t_\n\n",
            "# sent_id = b\n1\tb\t_\t_\t_\t_\t_\t_\t_\t_\n\n",
        ),
    )
    .unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&output)
        .arg(&input)
        .assert()
        .success();
    let export = |prepared| {
        let mut cmd = lingrep();
        cmd.args([
            "tokenize",
            "--output-format",
            "conllu",
            "--limit",
            "1",
            "--max-temp-bytes",
            "1",
        ]);
        if prepared {
            cmd.arg("--corpus").arg(&output);
        } else {
            cmd.arg(&input);
        }
        cmd.assert().success().get_output().stdout.clone()
    };
    let expected =
        b"# sent_id = a\n# text = a\n# lingrep_export = prefix 1\n1\ta\t_\t_\t_\t_\t_\t_\t_\t_\n\n";
    assert_eq!(export(false), expected);
    assert_eq!(export(true), expected);
}

#[test]
fn conllu_match_evidence_reports_original_and_analyzed_offsets() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("aligned.conllu");
    let artifact = directory.path().join("aligned.lingcorpus");
    let patterns = directory.path().join("offsets.lx");
    let source = concat!(
        "# sent_id = aligned\n",
        "1\tガラス\t_\t_\t_\t_\t_\t_\t_\tSpaceAfter=No|LingrepOriginalSpan=0:4\n",
        "2\tの\t_\t_\t_\t_\t_\t_\t_\tSpaceAfter=No|LingrepOriginalSpan=4:5\n",
        "3\t窓\t_\t_\t_\t_\t_\t_\t_\tSpaceAfter=No|LingrepOriginalSpan=5:6\n",
        "4\tを\t_\t_\t_\t_\t_\t_\t_\tSpaceAfter=No|LingrepOriginalSpan=6:7\n",
        "5\t開ける\t_\t_\t_\t_\t_\t_\t_\tLingrepOriginalSpan=7:10\n\n",
        "# sent_id = no-alignment\n1\t窓\t_\t_\t_\t_\t_\t_\t_\t_\n\n",
    );
    std::fs::write(&input, source).unwrap();
    std::fs::write(
        &patterns,
        "window := [text=窓]. opening := [text=窓] [text=を] [text=開ける].",
    )
    .unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .assert()
        .success();
    let query = |prepared| {
        let mut cmd = lingrep();
        cmd.args(["--json", "matches", "--evidence", "--patterns"])
            .arg(&patterns);
        if prepared {
            cmd.arg("--corpus").arg(&artifact);
        } else {
            cmd.arg(&input);
        }
        match_events(cmd.assert().success().get_output())
    };
    let matches = query(false);
    assert_eq!(matches, query(true));
    let aligned = |pattern| {
        &matches
            .iter()
            .find(|entry| {
                entry["data"]["pattern"] == pattern && entry["data"]["corpus_sentence_ordinal"] == 0
            })
            .unwrap()["data"]
    };
    assert_eq!(
        aligned("window")["char_span"],
        serde_json::json!({"start": 4, "end": 5})
    );
    assert_eq!(
        aligned("window")["evidence"]["original_char_span"],
        serde_json::json!({"start": 5, "end": 6})
    );
    assert_eq!(
        aligned("opening")["evidence"]["original_char_span"],
        serde_json::json!({"start": 5, "end": 10})
    );
    let unaligned = &matches
        .iter()
        .find(|entry| entry["data"]["corpus_sentence_ordinal"] == 1)
        .unwrap()["data"];
    assert_eq!(
        unaligned["char_span"],
        serde_json::json!({"start": 0, "end": 1})
    );
    assert!(unaligned["evidence"].get("original_char_span").is_none());
    let exported = lingrep()
        .args(["tokenize", "--output-format", "conllu", "--corpus"])
        .arg(&artifact)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    std::fs::write(&input, exported).unwrap();
    assert_eq!(matches, query(false));
}

#[test]
fn dictionary_queries_and_token_candidates_bind_to_the_recorded_dictionary() {
    let directory = tempfile::tempdir().unwrap();
    let dictionary = directory.path().join("homographs.dic");
    let other = directory.path().join("different.dic");
    let lexicon = |second_cost| {
        format!(
            "はし,0,0,1,名詞,普通名詞,一般,*,*,*,ハシ,橋,はし,ハシ,はし,ハシ,和,*,*,*,*,*,*,体,ハシ,ハシ,ハシ,ハシ,1,C4,*,101,11\nはし,0,0,{second_cost},名詞,普通名詞,一般,*,*,*,ハシ,箸,はし,ハシ,はし,ハシ,和,*,*,*,*,*,*,体,ハシ,ハシ,ハシ,ハシ,1,C4,*,102,12\n弧,0,0,1,名詞,普通名詞,一般,*,*,*,コ,弧\n"
        )
    };
    for (path, cost) in [(&dictionary, 5), (&other, 10)] {
        let lexicon = lexicon(cost);
        let built = vibrato_rkyv::SystemDictionaryBuilder::from_readers(
            lexicon.as_bytes(),
            b"1 1\n0 0 0".as_slice(),
            b"DEFAULT 0 1 0\nSPACE 0 1 0\n0x0020 SPACE".as_slice(),
            b"DEFAULT,0,0,100,*".as_slice(),
        )
        .unwrap();
        let mut bytes = Vec::new();
        built.write(&mut bytes).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let root = directory.path().join("source.jsonl");
    let artifact = directory.path().join("source.lingcorpus");
    std::fs::write(&root, "{\"sentences\":[\"はし\",\"弧\"]}\n").unwrap();
    lingrep_without_dictionary()
        .args(["corpus", "build", "--dict-path"])
        .arg(&dictionary)
        .arg("--output")
        .arg(&artifact)
        .arg(&root)
        .assert()
        .success();
    let query = |surface: &str| {
        let result = lingrep_without_dictionary()
            .args(["--json", "dictionary", "search", "--dict-path"])
            .arg(&dictionary)
            .arg(surface)
            .arg("--corpus")
            .arg(&artifact)
            .assert()
            .success();
        parse_jsonl(&result.get_output().stdout)
    };
    let entries = query("はし");
    let match_count = |row: &serde_json::Value, attribute: &str, expected: usize| {
        let link = &row["data"]["corpus_query"];
        assert_eq!(link["attribute"], attribute);
        let result = lingrep_without_dictionary()
            .args(["--json", "matches", "--corpus"])
            .arg(link["artifact"].as_str().unwrap())
            .arg("--pattern")
            .arg(link["pattern"].as_str().unwrap())
            .assert()
            .success();
        let records = parse_jsonl(&result.get_output().stdout);
        assert_eq!(
            records
                .iter()
                .filter(|event| event["type"] == "match")
                .count(),
            expected
        );
    };
    match_count(&entries[1], "unidic.lemmaid", 1);
    match_count(&entries[2], "unidic.lemmaid", 0);
    match_count(&query("弧")[1], "surface", 1);

    let reverse = |path: &std::path::Path| {
        lingrep_without_dictionary()
            .args(["--json", "dictionary", "candidates", "--dict-path"])
            .arg(path)
            .arg(&artifact)
            .args(["0", "0"])
            .output()
            .unwrap()
    };
    let response = reverse(&dictionary);
    crate::support::assert_success(&response);
    let candidates = parse_jsonl(&response.stdout);
    assert_eq!(candidates[0]["data"]["corpus_token"]["lemmaid"], "11");
    assert_eq!(candidates[1]["data"]["features"]["lemma"], "橋");
    assert_eq!(candidates[2]["data"]["features"]["lemma"], "箸");
    assert_eq!(candidates[1]["data"]["matches_token_lemmaid"], true);
    assert_eq!(candidates[2]["data"]["matches_token_lemmaid"], false);
    assert_ne!(
        candidates[1]["data"]["word_id"],
        candidates[2]["data"]["word_id"]
    );

    let wrong = reverse(&other);
    assert_eq!(wrong.status.code(), Some(2));
    assert!(wrong.stdout.is_empty());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("corpus dictionary digest"));
    let wrong = lingrep_without_dictionary()
        .args(["--json", "dictionary", "search", "--dict-path"])
        .arg(&other)
        .arg("はし")
        .arg("--corpus")
        .arg(&artifact)
        .output()
        .unwrap();
    assert_eq!(wrong.status.code(), Some(2));
    assert!(wrong.stdout.is_empty());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("corpus dictionary digest"));
}

#[test]
fn corpus_specific_annotations_match_and_group_directly_and_after_preparation() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("extensions.conllu");
    let artifact = directory.path().join("extensions.lingcorpus");
    std::fs::write(&input, concat!(
        "# sent_id = sample\n",
        "1\t猫\t猫\tNOUN\t_\tNumber[psor]=Plur,Sing|Clitic=Yes\t0\troot\t0:root\tLang=ja|lang=other|Tag=a|Tag=b|Flag|UnidicInfo=ネコ,猫,猫,猫,ネコ,,,ネコ,ネコ,猫\n",
        "2\tdogs\tdog\tNOUN\t_\t_\t1\tobj\t1:obj\tMSeg=dog-s|MGloss=dog-PL|Gloss=a=b\n\n",
    )).unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .assert()
        .success();
    for pattern in [
        "key: [$s.misc.lang]\np := s:[feat.Number[psor] has Sing & feat.Clitic has Yes & misc.lang=ja & miscset.tag has b & unidic.lform=ネコ & luw.lemma=猫].",
        "p := s:[morph.segment has dog & morph.gloss has PL & morph.pair has s:PL & morph.pair not has dog:PL & misc.gloss=a=b] where h:[unidic.pron=ネコ] -[enhanced obj]-> $s.",
    ] {
        let run = |prepared: bool| {
            let mut cli = lingrep();
            cli.args(["--json", "matches", "--pattern", pattern, "--limit", "all"]);
            if prepared {
                cli.arg("--corpus").arg(&artifact);
            } else {
                cli.arg(&input);
            }
            let result = cli.assert().success();
            let events = match_events(result.get_output());
            assert_eq!(
                events.len(),
                1,
                "{pattern} {}",
                String::from_utf8_lossy(&result.get_output().stderr)
            );
            events[0]["data"].clone()
        };
        let expected = run(false);
        assert_eq!(expected, run(true));
        let stdin = lingrep()
            .args([
                "--json",
                "matches",
                "--input-format",
                "conllu",
                "--pattern",
                pattern,
                "-",
            ])
            .write_stdin(std::fs::read(&input).unwrap())
            .assert()
            .success();
        let streamed = match_events(stdin.get_output());
        assert_eq!(streamed.len(), 1);
        for field in ["span", "captures", "graph_bindings", "key", "surface"] {
            assert_eq!(streamed[0]["data"][field], expected[field]);
        }
    }
    for option in [&input, &artifact] {
        let mut cli = lingrep();
        cli.args([
            "--json",
            "summarize",
            "--pattern",
            "key: [$w.misc.lang, $w.layer.psor.number, $w.featvalue.clitic]\nlang := w:[misc.lang=ja].",
        ]);
        if option == &artifact {
            cli.arg("--corpus");
        }
        let result = cli.arg(option).assert().success();
        let rows = parse_jsonl(&result.get_output().stdout);
        let row = rows.iter().find(|e| e["type"] == "summary").unwrap();
        let fields = &row["data"]["group"]["fields"];
        assert_eq!(fields[0]["value"], "ja");
        assert_eq!(fields[1]["value"], "Plur,Sing");
        assert_eq!(fields[2]["value"], "Yes");
        assert_eq!(row["data"]["count"], 1);
    }
}
