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
    let input = "走る:=[lemma=走る]. x:=か. # comment\n";
    let expected = "走る := [lemma=走る].\nx := か. # comment\n";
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

#[test]
fn rewrite_modes_are_opt_in_and_idempotent() {
    for (flag, source, expected) in [
        (
            "--simplify",
            "p := [lemma=猫 | lemma=\\u732B].",
            "p := [lemma=猫 | lemma=\\u732B].\n",
        ),
        (
            "--normalize",
            "p := [lemma != 犬 & lemma!=犬].",
            "p := [lemma!=犬].\n",
        ),
        (
            "--normalize",
            "p := [text=犬] # tail\n  [surface=猫].",
            "p := 犬 # tail\n  [surface=猫].\n",
        ),
        (
            "--simplify",
            "p := [text=猫 | text in {犬}] [lemma=猫 & lemma = 猫].",
            "p := [text in {猫, 犬}] [lemma=猫].\n",
        ),
        (
            "--simplify",
            "p :=\n  [text=猫]\n  [text=犬].",
            "p :=\n  猫\n  犬.\n",
        ),
        (
            "--normalize",
            "p := [upos=VERB & lemma=猫 & !(text=犬)].",
            "p := [!(text=犬) & lemma=猫 & upos=VERB].\n",
        ),
        (
            "--simplify",
            "p:=(( [text=猫] )){1} [text in {犬}]{0,1} [lemma in {鳥}]{1,} (魚){0,}.",
            "p := 猫 犬? [lemma=鳥]+ 魚*.\n",
        ),
        (
            "--simplify",
            "p:=[upos=VERB | upos=NOUN] [lemma=猫 & lemma=猫].",
            "p := [upos in {VERB, NOUN}] [lemma=猫].\n",
        ),
        (
            "--simplify",
            "p:=[surface=猫] [text=same_as] [text=where] [text=a-b] [text=123]. # keep",
            "p := [surface=猫] [text=same_as] [text=where] [text=a-b] [text=123]. # keep\n",
        ),
        (
            "--normalize",
            "p:=[upos in {VERB,NOUN} & lemma=${?form}]と[lemma=${?form}].",
            "p := [lemma=${?v1} & upos in {NOUN, VERB}] と [lemma=${?v1}].\n",
        ),
        (
            "--normalize",
            "p:=[lemma=${?x} & upos in {NOUN,VERB}] と [lemma=${?x}].",
            "p := [lemma=${?v1} & upos in {NOUN, VERB}] と [lemma=${?v1}].\n",
        ),
        (
            "--normalize",
            "p:=[lemma=${?x}] [lemma=${?y}] [lemma=${?x}]. q:=[lemma=${?z}].",
            "p := [lemma=${?v1}] [lemma=${?v2}] [lemma=${?v1}].\nq := [lemma=${?v1}].\n",
        ),
        (
            "--normalize",
            "p:=猫[text=犬]鳥. q:=(a b){0,1}.",
            "p := 猫 犬 鳥.\nq := (a b)?.\n",
        ),
    ] {
        let output = lingrep_without_dictionary()
            .args(["fmt", flag, "-"])
            .write_stdin(source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
        lingrep_without_dictionary()
            .args(["fmt", flag, "--check", "-"])
            .write_stdin(expected)
            .assert()
            .success();
    }
    lingrep_without_dictionary()
        .args(["fmt", "-"])
        .write_stdin("p:=[text=猫].")
        .assert()
        .success()
        .stdout("p := [text=猫].\n");
}

#[test]
fn lint_suggests_replacements_at_original_byte_offsets() {
    let source = "猫 := [text=猫].";
    let data = check(source, &["--lint"]);
    let warning = &data["warnings"][0];
    assert_eq!(warning["code"], "simplify_pattern");
    assert_eq!(
        warning["location"]["source_span"],
        json!({"start": 7, "end": 17})
    );
    assert!(warning["message"].as_str().unwrap().contains("猫"));
    assert_eq!(check(source, &[])["warnings"], json!([]));
}

#[test]
fn equivalent_compares_bound_patterns_without_equating_capture_order() {
    for (left, right, expected) in [
        ("[text=猫]", "猫", "equivalent"),
        ("猫 | 犬", "犬 | 猫", "equivalent"),
        ("猫", "犬", "different"),
        ("[!(lemma=猫)]", "[lemma!=猫]", "different"),
        (
            "[lemma=${?x}] [lemma=${?x}]",
            "[lemma=${?y}] [lemma=${?y}]",
            "equivalent",
        ),
        ("(?<a> 猫) | (?<b> 猫)", "(?<b> 猫) | (?<a> 猫)", "unknown"),
    ] {
        let output = lingrep_without_dictionary()
            .args(["--json", "check", "--pattern", left, "--equivalent", right])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{left}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result = &parse_jsonl(&output.stdout)[0]["data"]["equivalence"];
        assert_eq!(result["result"], expected, "{left}");
        if expected == "different" {
            assert!(!result["tokens"].as_array().unwrap().is_empty());
        }
    }
    let data = check(
        "fragment f := 猫. a := @f. b := 猫.",
        &["--equivalent", "a", "b"],
    );
    assert_eq!(data["equivalence"]["result"], "equivalent");
    let scoped = check(
        "fragment f := (?<x> 猫). a := @f::one. b := @f::two.",
        &["--equivalent", "a", "b", "--duplicates"],
    );
    assert_eq!(scoped["equivalence"]["result"], "unknown");
    assert_eq!(scoped["duplicates"], json!([]));
}

#[test]
fn duplicate_groups_resolve_references_and_keep_publication_and_source_distinct() {
    let dir = TempDir::new().unwrap();
    let other = dir.path().join("other.lx");
    std::fs::write(&other, "z := [text=猫].").unwrap();
    let data = check(
        "fragment f := 猫. a := @f. b := 猫. c := (?<cat> 猫).\noutput_name: \"other\"\nd := 猫.",
        &["--duplicates", "--compare-with", other.to_str().unwrap()],
    );
    let groups = data["duplicates"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    let sites = groups[0].as_array().unwrap();
    assert_eq!(
        sites
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["a", "b", "z"]
    );
    assert_eq!(sites[2]["location"]["source_file"], other.to_str().unwrap());
    assert_eq!(sites[2]["location"]["source_span"]["start"], 0);
}

#[test]
fn fmt_expands_one_normalized_pattern_with_identical_captures_and_matches() {
    use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};
    use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};
    let source = concat!(
        "set words := {猫, 犬}.\n",
        "test pet := text in @words.\n",
        "test animal := @pet.\n",
        "fragment pair := [@animal] [text=と].\n",
        "fragment tail := 鳥.\n",
        "p := (?<pairs> @pair+)犬@tail.\n"
    );
    let output = lingrep_without_dictionary()
        .args(["fmt", "--normalize", "--expand", "p", "-"])
        .write_stdin(source)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expanded = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        expanded,
        "p := (?<pairs> ([text in {犬, 猫}] と)+) 犬 鳥.\n"
    );

    let tokens: Vec<_> = ["猫", "と", "犬", "と", "犬", "鳥"]
        .into_iter()
        .map(|text| {
            let mut token = TokenInfo::default();
            token.set(TokenAttributeIndex::Orth, text.into());
            token
        })
        .collect();
    let matches = |text| {
        compile_catalog(
            PatternSource::named("pets.lx", text),
            CompileLimits::default(),
        )
        .unwrap()
        .matcher
        .try_find_matches(&tokens)
        .unwrap()
    };
    let original = matches(source);
    assert!(!original.is_empty());
    assert_eq!(matches(&expanded), original);
}

#[test]
fn fmt_refuses_expansions_that_cannot_stand_alone() {
    for (source, reason) in [
        ("q := 猫.", "no pattern named p"),
        ("test t := text=か. skip: @t\nq := a b. p := @q.", "skip"),
        ("fragment F := (?<v> 猫). p := @F.", "capture"),
        ("fragment F := 猫. p := @F::left.", "scope"),
        ("test t(x) := lemma=${x}. p := [@t(=猫)].", "scope"),
        ("output_name: \"alias\"\np := 猫.", "output_name"),
        ("p := @unknown.", "unknown"),
    ] {
        let output = lingrep_without_dictionary()
            .args(["fmt", "--normalize", "--expand", "p", "-"])
            .write_stdin(source)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{source}");
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(reason), "{source}: {stderr}");
    }
}

#[test]
fn check_compares_exact_token_spans_before_and_after_policy() {
    let directory = TempDir::new().unwrap();
    let catalog = directory.path().join("spans.lx");
    std::fs::write(
        &catalog,
        r#"
examples: ["猫と猫", {text: "猫と猫", spans: [[2,3],[0,1]]}, {text: "猫と猫", spans: [[2,3]]}]
cat := 猫.
examples: [{text: "猫がいる", spans: [[0,1]]}]
wide := 猫 が.
policy
  admit @cat terminal: {exact: true, anchor: sentence_end}.
end
"#,
    )
    .unwrap();
    let dictionary = lingrep_core::testing::MiniDictionary::new();
    let output = lingrep_without_dictionary()
        .args(["--json", "check", "--verify-examples", "--patterns"])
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
    let data = &events
        .iter()
        .find(|event| event["type"] == "check")
        .unwrap()["data"];
    assert_eq!(data["warnings"], json!([]));
    let report = &data["examples"];
    assert_eq!(report["checked"], 4, "{report}");
    let raw = &report["failures"];
    assert_eq!(raw.as_array().unwrap().len(), 2);
    assert_eq!(raw[0]["kind"], "span_mismatch");
    assert_eq!(raw[0]["expected_spans"], json!([[2, 3]]));
    assert_eq!(raw[0]["actual_spans"], json!([[0, 1], [2, 3]]));
    assert_eq!(raw[1]["actual_spans"], json!([[0, 2]]));
    let published = &report["post_policy_failures"];
    assert_eq!(published[0]["expected_spans"], json!([[0, 1], [2, 3]]));
    assert_eq!(published[0]["actual_spans"], json!([[2, 3]]));
}

#[test]
fn check_reports_composed_metadata_and_local_exceptions() {
    let data = check(
        r#"
schema
  pattern layer: string required
  pattern family: string required
  pattern note: string
end
bundle epistemic
  layer: "S2"
  note: "shared"
end
bundle you
  family: "よう"
  note: "shared"
end
use @epistemic
use @you
p := よう.
use @you
use @epistemic
override layer: "S1"
override note: none
q := よう.
"#,
        &[],
    );
    assert_eq!(
        data["definitions"][0]["metadata"],
        json!({"family":"よう","layer":"S2","note":"shared"}),
        "{data}"
    );
    assert_eq!(
        data["definitions"][1]["metadata"],
        json!({"family":"よう","layer":"S1"})
    );
}
