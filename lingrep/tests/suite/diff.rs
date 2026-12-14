// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::unwrap_used)]

//! `ling diff` over real `ling --json matches` streams.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::support::{assert_success, fixture, lingrep_without_dictionary, parse_jsonl};

const BASE: &str = "p := (?<n> [upos=NOUN]) [upos=ADP] (?<v> [upos=VERB]).";
/// `BASE` with the same spans and a wider `v` capture.
const WIDER_CAPTURE: &str = "p := (?<n> [upos=NOUN]) (?<v> [upos=ADP] [upos=VERB]).";
const SUBJECTS: &str =
    "p := (?<n> [upos=NOUN]) [upos=ADP] (?<v> [upos=VERB]) where $v -[nsubj]-> $n.";

fn matches(directory: &Path, name: &str, pattern: &str, extra: &[&str]) -> PathBuf {
    let output = lingrep_without_dictionary()
        .args([
            "--json",
            "matches",
            "--evidence",
            "--input-format",
            "conllu",
        ])
        .args(["--pattern", pattern])
        .args(extra)
        .arg(fixture("psycholinguistics.conllu"))
        .output()
        .unwrap();
    assert_success(&output);
    let path = directory.join(name);
    std::fs::write(&path, &output.stdout).unwrap();
    path
}

fn diff(a: &Path, b: &Path, extra: &[&str]) -> Vec<Value> {
    let output = lingrep_without_dictionary()
        .args(["--json", "diff"])
        .args([a, b])
        .args(extra)
        .output()
        .unwrap();
    assert_success(&output);
    let events = parse_jsonl(&output.stdout);
    assert!(
        events
            .iter()
            .all(|event| event["schema"] == "lingrep.diff/v1")
    );
    events
}

fn of<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|event| event["type"] == kind)
        .map(|event| &event["data"])
        .collect()
}

#[test]
fn diff_rejects_captures_outside_the_published_span() {
    let directory = tempfile::tempdir().unwrap();
    let path = matches(directory.path(), "matches.jsonl", BASE, &[]);
    let mut events = parse_jsonl(&std::fs::read(&path).unwrap());
    let record = events
        .iter_mut()
        .find(|event| event["type"] == "match")
        .unwrap();
    record["data"]["captures"][0]["span"]["end"] =
        json!(record["data"]["span"]["end"].as_u64().unwrap() + 1);
    let mut stream = std::fs::File::create(&path).unwrap();
    for event in events {
        use std::io::Write as _;
        serde_json::to_writer(&mut stream, &event).unwrap();
        writeln!(stream).unwrap();
    }

    let output = lingrep_without_dictionary()
        .args(["diff", "--level", "span"])
        .args([&path, &path])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("outside the match span"));
}

#[test]
fn diff_accepts_published_lexicon_matches() {
    let directory = tempfile::tempdir().unwrap();
    let catalog = directory.path().join("lexicon.lx");
    std::fs::write(&catalog, r#"lexicon words by [text] := {"新聞"}."#).unwrap();
    let result = lingrep_without_dictionary()
        .args([
            "--json",
            "matches",
            "--input-format",
            "conllu",
            "--patterns",
        ])
        .arg(catalog)
        .arg(fixture("psycholinguistics.conllu"))
        .output()
        .unwrap();
    assert_success(&result);
    let stream = directory.path().join("lexicon.jsonl");
    std::fs::write(&stream, result.stdout).unwrap();
    let events = diff(&stream, &stream, &["--level", "record"]);
    let definition = of(&events, "definition")[0];
    assert_eq!(definition["a"], "words");
    assert_eq!(definition["b"], "words");
    assert!(definition["shared"].as_u64().unwrap() > 0);
    assert_eq!(of(&events, "complete")[0]["differences_found"], false);
}

#[test]
fn a_definition_rename_preserves_records_under_the_same_output_name() {
    let directory = tempfile::tempdir().unwrap();
    let before = matches(
        directory.path(),
        "before.jsonl",
        "output_name: \"published\"\npattern before := (?<n> [upos=NOUN]).",
        &[],
    );
    let after = matches(
        directory.path(),
        "after.jsonl",
        "output_name: \"published\"\npattern after := (?<n> [upos=NOUN]).",
        &[],
    );
    let events = diff(&before, &after, &["--level", "record"]);
    let definition = of(&events, "definition")[0];
    assert_eq!(definition["a"], "published");
    assert_eq!(definition["b"], "published");
    assert!(definition["shared"].as_u64().unwrap() > 0);
    assert_eq!(of(&events, "complete")[0]["differences_found"], false);
}

#[test]
fn diff_requires_the_same_prepared_sentence_exclusions() {
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("fixture.lingcorpus");
    let built = lingrep_without_dictionary()
        .args(["corpus", "build", "--input-format", "conllu", "--output"])
        .arg(&corpus)
        .arg(fixture("psycholinguistics.conllu"))
        .output()
        .unwrap();
    assert_success(&built);
    let artifact = lingrep_corpus::CorpusArtifact::open(&corpus).unwrap();
    let exclusions = |name: &str, ordinal: u64| {
        let path = directory.path().join(name);
        std::fs::write(
            &path,
            json!({
                "analysis_identity": artifact.analysis_identity().to_string(),
                "sentence_ordinals": [ordinal],
            })
            .to_string(),
        )
        .unwrap();
        path
    };
    let first = exclusions("first.json", 0);
    let second = exclusions("second.json", 1);
    let run = |name: &str, exclusions: Option<&Path>| {
        let mut command = lingrep_without_dictionary();
        command
            .args(["--json", "matches", "--pattern", BASE, "--corpus"])
            .arg(&corpus);
        if let Some(exclusions) = exclusions {
            command.arg("--exclude-sentences").arg(exclusions);
        }
        let output = command.output().unwrap();
        assert_success(&output);
        let stream = directory.path().join(name);
        std::fs::write(&stream, output.stdout).unwrap();
        stream
    };
    let a = run("a.jsonl", Some(&first));
    let b = run("b.jsonl", Some(&second));
    let full = run("full.jsonl", None);
    for other in [&b, &full] {
        let refused = lingrep_without_dictionary()
            .args(["--json", "diff"])
            .args([&a, other])
            .output()
            .unwrap();
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("--exclude-sentences"));
    }
    let repeat = run("repeat.jsonl", Some(&first));
    let events = diff(&a, &repeat, &[]);
    assert_eq!(of(&events, "run")[0]["coverage"]["sentences_scanned"], 5);
    assert_eq!(of(&events, "complete")[0]["differences_found"], false);
}

#[test]
fn records_that_differ_only_in_captures_are_shared_spans_and_distinct_records() {
    let directory = tempfile::tempdir().unwrap();
    let a = matches(directory.path(), "a.jsonl", BASE, &[]);
    let b = matches(directory.path(), "b.jsonl", WIDER_CAPTURE, &[]);
    let published = |path: &Path| {
        parse_jsonl(&std::fs::read(path).unwrap())
            .into_iter()
            .filter(|event| event["type"] == "match")
            .map(|event| event["data"].clone())
            .collect::<Vec<_>>()
    };
    let (left, right) = (published(&a), published(&b));
    assert_eq!(left.len(), 5);
    // The two runs publish the same spans and different captures.
    for (left, right) in left.iter().zip(&right) {
        assert_eq!(left["span"], right["span"]);
        assert_eq!(left["captures"][0], right["captures"][0]);
        assert_ne!(left["captures"][1]["span"], right["captures"][1]["span"]);
    }

    let span = diff(&a, &b, &[]);
    assert_eq!(of(&span, "run")[0]["level"], "span");
    assert_eq!(
        of(&span, "run")[0]["coverage"],
        json!({"kind": "full", "sentences_scanned": 6})
    );
    assert_eq!(
        of(&span, "definition")[0],
        &json!({"a": "p", "b": "p", "shared": 5, "a_only": 0, "b_only": 0})
    );
    assert!(of(&span, "occurrence").is_empty());
    assert_eq!(of(&span, "complete")[0]["differences_found"], false);

    for level in ["record", "roles"] {
        let events = diff(&a, &b, &["--level", level, "--examples", "2"]);
        assert_eq!(of(&events, "run")[0]["level"], level);
        let definition = of(&events, "definition")[0];
        assert_eq!(
            (
                &definition["shared"],
                &definition["a_only"],
                &definition["b_only"]
            ),
            (&json!(0), &json!(5), &json!(5)),
            "{level}"
        );
        let occurrences = of(&events, "occurrence");
        assert_eq!(
            occurrences
                .iter()
                .map(|occurrence| occurrence["status"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["a_only", "a_only", "b_only", "b_only"]
        );
        assert_eq!(occurrences[0]["sentence"], "新聞を子どもが読む");
        assert_eq!(occurrences[0]["corpus_sentence_ordinal"], 0);
        // Both records have the same span and different capture positions.
        assert_ne!(occurrences[0]["unit"], occurrences[2]["unit"], "{level}");
        assert_eq!(of(&events, "complete")[0]["differences_found"], true);
    }
}

#[test]
fn a_run_stopped_at_a_limit_is_compared_over_the_sentences_it_completed() {
    let directory = tempfile::tempdir().unwrap();
    // A direct run stopped at --limit records no corpus identity; a prepared
    // corpus states it before the first sentence.
    let corpus = directory.path().join("fixture.lingcorpus");
    let built = lingrep_without_dictionary()
        .args(["corpus", "build", "--input-format", "conllu", "--output"])
        .arg(&corpus)
        .arg(fixture("psycholinguistics.conllu"))
        .output()
        .unwrap();
    assert_success(&built);
    let prepared = |name: &str, pattern: &str, extra: &[&str]| {
        let output = lingrep_without_dictionary()
            .args(["--json", "matches", "--evidence", "--pattern", pattern])
            .args(extra)
            .arg("--corpus")
            .arg(&corpus)
            .output()
            .unwrap();
        assert_success(&output);
        let path = directory.path().join(name);
        std::fs::write(&path, &output.stdout).unwrap();
        path
    };
    let a = prepared("a.jsonl", BASE, &[]);
    let full = prepared("full.jsonl", SUBJECTS, &[]);
    let limited = prepared("limited.jsonl", SUBJECTS, &["--limit", "2"]);

    let direct = matches(
        directory.path(),
        "direct.jsonl",
        SUBJECTS,
        &["--limit", "2"],
    );
    let refused = lingrep_without_dictionary()
        .arg("diff")
        .args([&direct, &direct])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("prepared corpus"));

    let events = diff(&a, &full, &[]);
    assert_eq!(
        of(&events, "definition")[0],
        &json!({"a": "p", "b": "p", "shared": 2, "a_only": 3, "b_only": 0})
    );

    let events = diff(&a, &limited, &[]);
    assert_eq!(
        of(&events, "run")[0]["coverage"],
        json!({"kind": "prefix", "before_corpus_sentence": 2})
    );
    assert_eq!(
        of(&events, "definition")[0],
        &json!({"a": "p", "b": "p", "shared": 1, "a_only": 1, "b_only": 0})
    );

    let text = lingrep_without_dictionary()
        .arg("diff")
        .args([&limited, &limited])
        .output()
        .unwrap();
    assert_success(&text);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.ends_with(
            "no difference in the sentences before corpus sentence 2, where a run stopped at --limit\n"
        ),
        "{text}"
    );
    assert!(!text.contains("equivalent") && !text.contains("identical"));
}

#[test]
fn definitions_are_paired_by_name_or_named_and_incomparable_runs_exit_2() {
    let directory = tempfile::tempdir().unwrap();
    let catalog = directory.path().join("two.lx");
    std::fs::write(
        &catalog,
        format!("{BASE}\n{}\n", SUBJECTS.replacen("p :=", "subjects :=", 1)),
    )
    .unwrap();
    let both = lingrep_without_dictionary()
        .args([
            "--json",
            "matches",
            "--input-format",
            "conllu",
            "--patterns",
        ])
        .arg(&catalog)
        .arg(fixture("psycholinguistics.conllu"))
        .output()
        .unwrap();
    assert_success(&both);
    let both_path = directory.path().join("both.jsonl");
    std::fs::write(&both_path, &both.stdout).unwrap();
    let a = matches(directory.path(), "a.jsonl", BASE, &[]);

    // Two definitions of one run.
    let events = diff(
        &both_path,
        &both_path,
        &["--a-pattern", "p", "--b-pattern", "subjects"],
    );
    assert_eq!(
        of(&events, "definition")[0],
        &json!({"a": "p", "b": "subjects", "shared": 2, "a_only": 3, "b_only": 0})
    );

    // Two catalog revisions: `subjects` exists only in the second.
    let events = diff(&a, &both_path, &[]);
    assert_eq!(of(&events, "definition").len(), 1);
    let complete = of(&events, "complete")[0];
    assert_eq!(
        complete["b_only_definitions"],
        json!([{"name": "subjects", "records": 2}])
    );
    assert_eq!(complete["differences_found"], true);

    let retained = matches(directory.path(), "retained.jsonl", BASE, &["--retain", "2"]);
    let output = lingrep_without_dictionary()
        .arg("diff")
        .args([&a, &retained])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--retain"));
}

#[test]
fn definitions_are_compared_under_their_published_names() {
    let directory = tempfile::tempdir().unwrap();
    let run = |name: &str, body: &str| {
        let catalog = directory.path().join(format!("{name}.lx"));
        std::fs::write(
            &catalog,
            format!("output_name: \"x\"\npattern p := {body}.\n"),
        )
        .unwrap();
        let output = lingrep_without_dictionary()
            .args(["--json", "matches", "--input-format", "conllu"])
            .args([
                "--source-metadata",
                if name == "a" {
                    "@sentence.sent_id"
                } else {
                    "@sentence.text"
                },
            ])
            .arg("--patterns")
            .arg(&catalog)
            .arg(fixture("psycholinguistics.conllu"))
            .output()
            .unwrap();
        assert_success(&output);
        let path = directory.path().join(format!("{name}.jsonl"));
        std::fs::write(&path, &output.stdout).unwrap();
        path
    };
    let a = run("a", "[upos=NOUN]");
    let b = run("b", "[upos=VERB]");

    let events = diff(&a, &b, &[]);
    let definition = of(&events, "definition")[0];
    assert_eq!(definition["a"], "x");
    assert_eq!(definition["shared"], 0);
    assert_ne!(definition["a_only"], 0);
    assert_ne!(definition["b_only"], 0);

    // Requested source metadata is not part of the published record.
    let a_again = run("b", "[upos=NOUN]");
    let events = diff(&a, &a_again, &["--level", "record"]);
    assert_eq!(of(&events, "complete")[0]["differences_found"], false);
}

#[test]
fn a_run_made_with_evidence_and_one_made_without_publish_equal_records() {
    let directory = tempfile::tempdir().unwrap();
    let run = |name: &str, extra: &[&str]| {
        let output = lingrep_without_dictionary()
            .args(["--json", "matches", "--input-format", "conllu"])
            .args(extra)
            .arg("--patterns")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../patterns/processing/reading-predictors.lx"
            ))
            .arg(fixture("psycholinguistics.conllu"))
            .output()
            .unwrap();
        assert_success(&output);
        let path = directory.path().join(name);
        std::fs::write(&path, &output.stdout).unwrap();
        path
    };
    let evidence = run("evidence.jsonl", &["--evidence"]);
    let plain = run("plain.jsonl", &[]);
    // The catalog publishes graph node bindings, whose attributes are read
    // from tokens that carry more attributes under --evidence.
    let node_bindings = parse_jsonl(&std::fs::read(&plain).unwrap())
        .iter()
        .filter(|event| event["type"] == "match")
        .filter_map(|event| event["data"]["graph_bindings"].as_array().cloned())
        .flatten()
        .filter(|binding| binding["binding_kind"] == "node")
        .count();
    assert_ne!(node_bindings, 0);

    let events = diff(&evidence, &plain, &["--level", "record"]);
    let complete = of(&events, "complete")[0];
    assert_ne!(complete["shared"], 0);
    assert_eq!(complete["differences_found"], false, "{complete}");
}

#[test]
fn one_sided_occurrences_of_a_sentence_are_listed_in_token_order() {
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("long.conllu");
    let mut sentence = String::from("# text = long\n");
    for id in 1..=12 {
        let upos = match id {
            3 => "NOUN",
            11 => "VERB",
            12 => "AUX",
            _ => "ADP",
        };
        sentence.push_str(&format!(
            "{id}\tw{id}\tw{id}\t{upos}\t_\t_\t0\troot\t_\t_\n"
        ));
    }
    sentence.push('\n');
    std::fs::write(&corpus, sentence).unwrap();
    let run = |name: &str, pattern: &str| {
        let output = lingrep_without_dictionary()
            .args(["--json", "matches", "--input-format", "conllu"])
            .args(["--pattern", pattern])
            .arg(&corpus)
            .output()
            .unwrap();
        assert_success(&output);
        let path = directory.path().join(name);
        std::fs::write(&path, &output.stdout).unwrap();
        path
    };
    let a = run("a.jsonl", "p := [upos=NOUN] | [upos=VERB] [upos=AUX].");
    let b = run("b.jsonl", "p := [upos=PUNCT].");

    for level in ["span", "record"] {
        let spans = |examples: &str| {
            let events = diff(&a, &b, &["--level", level, "--examples", examples]);
            assert_eq!(of(&events, "definition")[0]["a_only"], 2, "{level}");
            of(&events, "occurrence")
                .iter()
                .map(|occurrence| occurrence["span"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            spans("3"),
            [
                json!({"start": 2, "end": 3}),
                json!({"start": 10, "end": 12})
            ],
            "{level}"
        );
        assert_eq!(spans("1"), [json!({"start": 2, "end": 3})], "{level}");
    }
}

#[test]
fn human_output_shows_terminal_controls_in_stream_text_as_visible_text() {
    let directory = tempfile::tempdir().unwrap();
    let a = matches(directory.path(), "a.jsonl", BASE, &[]);
    let hostile = directory.path().join("hostile.jsonl");
    let stream = std::fs::read_to_string(&a).unwrap();
    let mut seen = false;
    let lines = stream
        .lines()
        .filter(|line| {
            // Drop one match so the other stream reports it as an occurrence.
            let is_match = line.contains("\"type\":\"match\"");
            let drop = is_match && !seen;
            seen |= is_match;
            !drop
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&hostile, lines).unwrap();
    let escaped = stream.replace("\"surface\":\"", "\"surface\":\"\\u001b[2J");
    assert_ne!(escaped, stream);
    std::fs::write(&a, escaped).unwrap();

    let output = lingrep_without_dictionary()
        .arg("diff")
        .args([&a, &hostile])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("a_only"), "{stdout}");
    assert!(!stdout.contains('\u{1b}'), "{stdout:?}");
}
