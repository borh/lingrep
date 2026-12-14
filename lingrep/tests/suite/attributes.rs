//! CLI coverage reports and their source and output contracts.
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

use std::io::{Read, pipe};
use std::path::Path;
use std::process::Stdio;

use lingrep_core::testing::MiniDictionary;
use lingrep_core::token_match::{AttributeKey, TokenSchema};
use tempfile::TempDir;

use crate::support::{assert_success, dict_path, fixture, lingrep, lingrep_std, parse_jsonl};

const OUT_OF_VOCABULARY: &str = "qwertyzxcv";

struct Corpus {
    _directory: TempDir,
    path: std::path::PathBuf,
}

fn corpus_of(text: &str) -> Corpus {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("corpus.txt");
    std::fs::write(&path, format!("{text}\n")).unwrap();
    Corpus {
        _directory: directory,
        path,
    }
}

/// Invoke the binary over a one-sentence direct corpus. `--patterns` values
/// are resolved through `fixture()` so the test does not depend on the
/// process working directory.
fn run_on_text(args: &[&str], dictionary: &Path) -> String {
    let corpus = corpus_of(OUT_OF_VOCABULARY);
    let mut command = lingrep();
    command.arg("coverage").arg("--dict-path").arg(dictionary);
    let mut arguments = args.iter().peekable();
    while let Some(argument) = arguments.next() {
        command.arg(argument);
        if *argument == "--patterns" {
            let value = arguments.next().expect("--patterns takes a value");
            command.arg(catalog_path(value));
        }
    }
    let output = command.arg(&corpus.path).output().unwrap();
    assert!(
        output.status.success(),
        "status {:?}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn catalog_path(value: &str) -> std::path::PathBuf {
    match value.strip_prefix("fixtures/") {
        Some(name) => fixture(name),
        None => std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(value),
    }
}

#[test]
fn coverage_reports_every_schema_attribute_once() {
    let output = run_on_text(&["--json"], MiniDictionary::new().path());
    let records = parse_jsonl(output.as_bytes());
    let mut actual = records
        .iter()
        .filter(|record| record["type"] == "coverage")
        .map(|record| record["data"]["attribute"].as_str().unwrap())
        .collect::<Vec<_>>();
    let schema = TokenSchema::unidic_morphology();
    let mut expected = schema
        .keys()
        .iter()
        .map(AttributeKey::as_str)
        .collect::<Vec<_>>();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected);
}

/// Pretokenized input already carries the values coverage is meant to count.
/// It must therefore receive the same full-schema projection as a prepared
/// artifact instead of being sent through the analyzer with no projection.
#[test]
fn catalog_free_conllu_coverage_counts_pretokenized_attributes() {
    let directory = TempDir::new().unwrap();
    let input = directory.path().join("one.conllu");
    std::fs::write(
        &input,
        "# sent_id = one\n# text = walked\n1\twalked\twalk\tVERB\tVBD\tTense=Past|VerbForm=Fin\t0\troot\t_\t_\n\n",
    )
    .unwrap();
    let output = lingrep()
        .args(["--json", "coverage", "--input-format", "conllu"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "status {:?}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let feature = stdout
        .lines()
        .find(|line| line.contains(r#""attribute":"feat.Tense""#))
        .expect("the full CoNLL-U feature schema is reported");
    assert!(feature.contains(r#""present":1"#), "{feature}");
}

/// The only subject that exercises a non-zero absent join. Without it the
/// cross-reference is untested on the path it exists for.
#[test]
fn an_exclusion_over_a_partial_attribute_is_reported_exposed() {
    let output = run_on_text(
        &["--json", "--patterns", "fixtures/pron-exclusion.lx"],
        MiniDictionary::new().path(),
    );

    let exclusion = output
        .lines()
        .find(|line| line.contains(r#""type":"exclusion""#))
        .expect("the catalog has one exclusion");
    assert!(exclusion.contains(r#""status":"exposed""#), "{exclusion}");
    assert!(
        exclusion.contains(r#""attribute":"unidic.pron""#),
        "{exclusion}"
    );
    assert!(
        !exclusion.contains(r#""absent_in_corpus":0"#),
        "{exclusion}"
    );
}

/// The complement's own subject at the CLI boundary. An implementation keying
/// on "negative-looking operator" would pass every other test here.
#[test]
fn a_complemented_exclusion_is_not_reported_at_all() {
    let output = run_on_text(
        &["--json", "--patterns", "fixtures/pron-complement.lx"],
        MiniDictionary::new().path(),
    );

    assert!(!output.contains(r#""type":"exclusion""#), "{output}");
}

/// `double-wo.lx` uses `orthBase!=`, which depends on the surface fallback
/// making `orthbase` total under the stock dictionary.
#[test]
fn the_double_wo_catalog_is_clean_under_the_stock_dictionary() {
    let output = run_on_text(
        &[
            "--json",
            "--patterns",
            "patterns/argument-structure/double-wo.lx",
        ],
        &dict_path(),
    );

    let exclusions: Vec<&str> = output
        .lines()
        .filter(|line| line.contains(r#""type":"exclusion""#))
        .collect();
    assert!(
        !exclusions.is_empty(),
        "the catalog has exclusions to check"
    );
    for exclusion in exclusions {
        assert!(exclusion.contains(r#""status":"clean""#), "{exclusion}");
    }
}

/// `--where` must actually scope. Copying `tokenize`, which never reads
/// `args.input.scope`, would leave this admitting everything and reporting a
/// scope that is simply false.
#[test]
fn a_clause_admitting_nothing_reports_unknown() {
    let output = run_on_text(
        &[
            "--json",
            "--patterns",
            "fixtures/pron-exclusion.lx",
            "--where",
            "@document.genre = ジャンルなし",
        ],
        MiniDictionary::new().path(),
    );

    assert!(output.contains(r#""admitted_tokens":0"#), "{output}");
    let exclusion = output
        .lines()
        .find(|line| line.contains(r#""type":"exclusion""#))
        .expect("the exclusion is still reported");
    assert!(exclusion.contains(r#""status":"unknown""#), "{exclusion}");
}

/// The `unused_section_labels` warning `matches` and `summarize` emit, over
/// files read directly and over a prepared artifact.
#[test]
fn coverage_warns_about_a_section_label_the_corpus_does_not_record() {
    let dictionary = MiniDictionary::new();
    let directory = TempDir::new().unwrap();
    let documents = directory.path().join("documents");
    std::fs::create_dir(&documents).unwrap();
    std::fs::write(
        documents.join("a.md"),
        "# Methods {.methods}\n\n猫が走った。\n",
    )
    .unwrap();
    let build = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg(&documents)
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let artifact = std::fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "lingcorpus")
        })
        .expect("corpus build writes an artifact beside its source");

    for source in [
        vec![
            "--dict-path".into(),
            dictionary.path().as_os_str().to_owned(),
            documents.clone().into_os_string(),
        ],
        vec!["--corpus".into(), artifact.into_os_string()],
    ] {
        let output = lingrep()
            .arg("coverage")
            .args(&source)
            .args(["--where", "@section = nosuch"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{source:?}: {stderr}");
        assert!(
            stderr.contains(
                "warning[unused_section_labels]: --where names section `nosuch` this corpus \
                 does not record; it records `methods`"
            ),
            "{source:?}: {stderr}"
        );
    }
}

/// `--plan` must report the catalog a real run would compile, or it
/// describes a different invocation than the one it is explaining.
#[test]
fn explain_reports_the_catalog_when_one_is_given() {
    let output = run_on_text(
        &[
            "--json",
            "--plan",
            "--patterns",
            "fixtures/pron-exclusion.lx",
        ],
        MiniDictionary::new().path(),
    );

    assert!(output.contains("pron-exclusion.lx"), "{output}");
}

/// The two projections the closed-pipe test below cannot observe: its reader
/// is gone before the run starts.
#[test]
fn the_tsv_and_human_projections_report_every_attribute_too() {
    let dictionary = MiniDictionary::new();
    let attributes = TokenSchema::unidic_morphology().keys().len();
    let tsv = run_on_text(&["--tsv"], dictionary.path());
    assert_eq!(tsv.lines().count(), attributes, "{tsv}");

    let human = run_on_text(&[], dictionary.path());
    assert_eq!(
        human.lines().filter(|line| line.starts_with("  ")).count(),
        attributes,
        "{human}"
    );
}

/// A closed JSONL pipe is a diagnosed failure, a closed TSV pipe is a quiet
/// failure, and closing human stdout is successful display termination.
/// Asserting only the JSONL case would leave two thirds of the documented rule
/// unproved, including the two that must not emit a diagnostic.
///
/// The reader is closed before the child is spawned rather than after reading
/// a line from it. `attributes` publishes one coverage table at the end of the
/// run, and a few kilobytes fit the pipe buffer whole, so the writer never
/// blocks: a test that read a line first was racing the child's own exit for a
/// window under a millisecond wide, and lost it whenever the reader thread was
/// descheduled. A reader that is already gone is the same condition for the
/// writer, decided before the run begins.
#[cfg(unix)]
#[test]
fn closing_stdout_distinguishes_protocol_failure_tsv_and_human_output() {
    let dictionary = MiniDictionary::new();
    for (flags, expected, diagnosed) in [
        (vec!["--json"], Some(1), true),
        (vec!["--tsv"], Some(1), false),
        (vec![], Some(0), false),
    ] {
        let corpus = corpus_of(OUT_OF_VOCABULARY);
        let (reader, writer) = pipe().unwrap();
        let mut command = lingrep_std();
        command
            .arg("coverage")
            .arg("--dict-path")
            .arg(dictionary.path());
        command
            .args(&flags)
            .arg(&corpus.path)
            .stdout(Stdio::from(writer))
            .stderr(Stdio::piped());
        drop(reader);
        let mut child = command.spawn().unwrap();

        let mut stderr = Vec::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_end(&mut stderr)
            .unwrap();
        let status = child.wait().unwrap();

        let stderr = String::from_utf8_lossy(&stderr);
        assert_eq!(status.code(), expected, "{flags:?}: {stderr}");
        if diagnosed {
            let diagnostics = parse_jsonl(stderr.as_bytes());
            assert_eq!(diagnostics.len(), 1, "{flags:?}: {stderr}");
            assert_eq!(diagnostics[0]["data"]["code"], "broken_pipe");
        } else {
            assert!(stderr.is_empty(), "{flags:?}: {stderr}");
        }
    }
}

/// Both contracts must be discoverable, or the command's output is
/// undocumented. `schema` and `describe` are separate surfaces from
/// `--plan`, and only these exercise them.
#[test]
fn both_contracts_are_discoverable_from_the_cli() {
    let schema = lingrep()
        .args(["contracts", "lingrep.attributes/v1", "--json"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&schema.stdout).contains("lingrep.attributes/v1"),
        "{}",
        String::from_utf8_lossy(&schema.stdout)
    );

    let described = lingrep()
        .args(["describe", "coverage", "--json"])
        .output()
        .unwrap();
    let described = String::from_utf8_lossy(&described.stdout);
    assert!(described.contains("lingrep.attributes/v1"), "{described}");
    assert!(
        described.contains("lingrep.attributes-tsv/v1"),
        "{described}"
    );
}

#[test]
fn scope_counts_equal_summarize_counters_for_the_same_clause() {
    let dictionary = MiniDictionary::new();
    let directory = TempDir::new().unwrap();
    let root = directory.path().join("corpus");
    std::fs::create_dir(&root).unwrap();
    for (name, text) in [
        (
            "recent.md",
            "---\nyear: 2020\n---\n\n# Methods {.methods}\n\n猫が鳥を見る。\n猫も犬を見る。\n\n\
             # Results {.results}\n\n猫は犬である。\n",
        ),
        (
            "old.md",
            "---\nyear: 2005\n---\n\n# Methods {.methods}\n\n犬が鳥を見る。\n",
        ),
        (
            "discussion.md",
            "---\nyear: 2020\n---\n\n# Discussion {.discussion}\n\n猫が鳥を見る。\n",
        ),
        ("empty.md", "---\nyear: 2020\n---\n"),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    let artifact = directory.path().join("documents.lingcorpus");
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

    let run = |prepared: bool, arguments: &[&str], clause: Option<&str>| {
        let mut command = lingrep();
        command.arg("--json").args(arguments);
        if let Some(clause) = clause {
            command.args(["--where", clause]);
        }
        if prepared {
            command.arg("--corpus").arg(&artifact);
        } else {
            command.arg("--dict-path").arg(dictionary.path()).arg(&root);
        }
        let output = command.output().unwrap();
        assert_success(&output);
        parse_jsonl(&output.stdout)
    };

    for (clause, documents) in [
        (None, 3),
        (Some("@document.year >= 2010"), 2),
        (Some("@section = methods"), 2),
        (Some("@section = methods & @document.year >= 2010"), 1),
    ] {
        for prepared in [false, true] {
            let case = format!("clause={clause:?} prepared={prepared}");
            let summarize = run(
                prepared,
                &[
                    "summarize",
                    "--by-document",
                    "--pattern",
                    "cat := [lemma=猫].",
                ],
                clause,
            );
            let counters = &summarize
                .iter()
                .find(|record| record["type"] == "complete")
                .unwrap()["data"]["counters"];
            let tokens: u64 = summarize
                .iter()
                .filter(|record| record["type"] == "document")
                .map(|record| record["data"]["tokens_admitted"].as_u64().unwrap())
                .sum();
            let coverage = run(prepared, &["coverage"], clause);
            let scope = &coverage
                .iter()
                .find(|record| record["type"] == "scope")
                .unwrap()["data"];
            assert_eq!(counters["documents_admitted"], documents, "{case}");
            assert_eq!(
                scope["admitted_documents"], counters["documents_admitted"],
                "{case}"
            );
            assert_eq!(
                scope["admitted_sentences"], counters["sentences_admitted"],
                "{case}"
            );
            assert_eq!(scope["admitted_tokens"], tokens, "{case}");
        }
    }
}
