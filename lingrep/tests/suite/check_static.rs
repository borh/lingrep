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
//! Static catalog findings from `ling check`.

use serde_json::{Value, json};
use tempfile::TempDir;

use crate::support::{lingrep_without_dictionary, parse_jsonl};

fn check(source: &str, flags: &[&str]) -> Value {
    let directory = TempDir::new().unwrap();
    let catalog = directory.path().join("c.lx");
    std::fs::write(&catalog, source).unwrap();
    let output = lingrep_without_dictionary()
        .args(["--json", "check", "--patterns"])
        .arg(&catalog)
        .args(flags)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    parse_jsonl(&output.stdout)
        .into_iter()
        .find(|event| event["type"] == "check")
        .expect("a check event")["data"]
        .clone()
}

#[test]
fn check_points_nfa_state_budget_errors_at_the_emitting_definition() {
    let directory = TempDir::new().unwrap();
    let catalog = directory.path().join("limit.lx");
    std::fs::write(
        &catalog,
        "fragment pair := (a | b).\n\nexpensive := @pair{17}.\n",
    )
    .unwrap();
    for flags in [&[][..], &["--json"][..]] {
        let output = lingrep_without_dictionary()
            .args(flags)
            .args(["check", "--patterns"])
            .arg(&catalog)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let diagnostic = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        for expected in [
            "LimitExceeded",
            "NFA states",
            "expensive",
            "262143",
            "131072",
        ] {
            assert!(diagnostic.contains(expected), "{diagnostic}");
        }
        if flags.is_empty() {
            assert!(diagnostic.contains("limit.lx:3:1"), "{diagnostic}");
        } else {
            assert!(diagnostic.contains("\"line\":3"), "{diagnostic}");
        }
    }
}

#[test]
fn check_warns_about_a_test_no_token_satisfies() {
    let source = "a := [text=x] [upos=VERB & upos=NOUN].\n";
    let report = check(source, &[]);
    let start = source.find("[upos").unwrap();
    assert_eq!(
        report["warnings"],
        json!([
            {
                "code": "unsatisfiable_test",
                "message": "`a`: no token satisfies [upos=VERB & upos=NOUN]",
                "location": {
                    "source_file": report["warnings"][0]["location"]["source_file"],
                    "source_span": {"start": start, "end": source.len() - 2},
                },
            },
            {
                "code": "unsatisfiable_definition",
                "message": "`a` matches no token sequence",
                "location": {
                    "source_file": report["warnings"][1]["location"]["source_file"],
                    "source_span": report["warnings"][1]["location"]["source_span"],
                },
            },
        ])
    );
    assert_eq!(report.get("containment"), None);
}

#[test]
fn check_warns_when_patterns_with_one_output_name_match_the_same_span() {
    let source = concat!(
        "output_name: \"shared\"\nfirst := [text in {x, y}].\n",
        "output_name: \"shared\"\nsecond := [text in {y, z}].\n",
        "output_name: \"shared\"\ndisjoint := w.\n",
        "different := y.\n",
        "output_name: \"shared\"\nimpossible := [text=x & text=z].\n",
    );
    let report = check(source, &[]);
    let warnings = report["warnings"].as_array().unwrap();
    let duplicates = warnings
        .iter()
        .filter(|warning| warning["code"] == "shared_output_span")
        .collect::<Vec<_>>();
    assert_eq!(duplicates.len(), 1, "{warnings:?}");
    let message = duplicates[0]["message"].as_str().unwrap();
    for name in ["`first`", "`second`", "`shared`"] {
        assert!(message.contains(name), "{message}");
    }
    assert!(duplicates[0]["location"]["source_span"]["start"].is_number());
}

#[test]
fn check_lists_contained_definitions_on_request() {
    let report = check(
        concat!(
            "specific := [lemma=こと] [text=も].\n",
            "general := [lemma=こと] [text in {は, も}].\n",
            "same := [lemma=こと] ([text=は] | [text=も]).\n",
            "anchored := ^ [text=も].\n",
        ),
        &["--containment"],
    );
    assert_eq!(
        report["containment"],
        json!({
            "pairs": [
                {"contained": "general", "containing": "same", "equivalent": true},
                {"contained": "specific", "containing": "general", "equivalent": false},
                {"contained": "specific", "containing": "same", "equivalent": false},
            ],
            "not_decided": [
                {"definition": "anchored", "construct": "a position assertion"},
            ],
        })
    );
}

#[test]
fn fmt_handles_check_mode_and_stdin_without_a_dictionary() {
    let directory = TempDir::new().unwrap();
    let catalog = directory.path().join("format.lx");
    let input = "走る:=[lemma=走る].\n";
    let expected = "走る := [lemma=走る].\n";
    std::fs::write(&catalog, input).unwrap();
    let check = lingrep_without_dictionary()
        .args(["fmt", "--check"])
        .arg(&catalog)
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(1));
    assert!(check.stdout.is_empty());
    assert_eq!(std::fs::read_to_string(&catalog).unwrap(), input);

    let output = lingrep_without_dictionary()
        .args(["fmt", "-"])
        .write_stdin(input)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, expected.as_bytes());

    std::fs::write(&catalog, expected).unwrap();
    let check = lingrep_without_dictionary()
        .args(["fmt", "--check"])
        .arg(&catalog)
        .output()
        .unwrap();
    assert!(check.status.success());
    assert!(check.stdout.is_empty() && check.stderr.is_empty());
}

#[test]
fn named_example_checks_use_policy_from_the_full_catalog() {
    let directory = TempDir::new().unwrap();
    let catalog = directory.path().join("examples.lx");
    std::fs::write(
        &catalog,
        r#"
examples: ["猫"]
focus := 猫.
examples: ["犬"]
other := 猫.
policy
  exclude @focus with: @other, relation: in_sentence, evidence: current.
end
"#,
    )
    .unwrap();
    let dictionary = lingrep_core::testing::MiniDictionary::new();
    let output = lingrep_without_dictionary()
        .args([
            "--json",
            "check",
            "--verify-examples",
            "--name",
            "focus",
            "--patterns",
        ])
        .arg(catalog)
        .arg("--dict-path")
        .arg(dictionary.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events = parse_jsonl(&output.stdout);
    let report = &events
        .iter()
        .find(|event| event["type"] == "check")
        .unwrap()["data"]["examples"];
    assert_eq!(report["checked"], 1);
    assert_eq!(report["failures"], json!([]));
    assert_eq!(report["post_policy_checked"], 1);
    assert_eq!(report["post_policy_failures"][0]["definition"], "focus");
}

#[test]
fn named_fragment_examples_check_the_body_without_publication_policy() {
    let directory = TempDir::new().unwrap();
    let catalog = directory.path().join("fragment.lx");
    std::fs::write(
        &catalog,
        r#"
fragment noun := [upos=NOUN].
examples: ["猫", "犬"]
counterexamples: ["猫"]
fragment focus := ^ @noun 猫? $.
examples: ["犬"]
other := 猫.
policy
  exclude @other with: @focus, relation: in_sentence, evidence: raw.
end
"#,
    )
    .unwrap();
    let dictionary = lingrep_core::testing::MiniDictionary::new();
    let output = lingrep_without_dictionary()
        .args([
            "--json",
            "check",
            "--verify-examples",
            "--name",
            "focus",
            "--patterns",
        ])
        .arg(catalog)
        .arg("--dict-path")
        .arg(dictionary.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events = parse_jsonl(&output.stdout);
    let report = &events
        .iter()
        .find(|event| event["type"] == "check")
        .unwrap()["data"]["examples"];
    assert_eq!(report["checked"], 3);
    assert_eq!(report["post_policy_checked"], 0);
    assert_eq!(report["failures"].as_array().unwrap().len(), 1);
    assert_eq!(report["failures"][0]["definition"], "focus");
    assert_eq!(report["failures"][0]["kind"], "unexpected_match");
}
