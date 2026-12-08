// Exempt test/bench/example code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::string_slice, clippy::unwrap_used)]

use std::fmt::Write as _;
use std::path::Path;

use crate::support::{lingrep, lingrep_without_dictionary};

const GOLDEN: &str = "tests/golden/query-runs.txt";

const CONLLU: &str = "\
# newdoc id = d1
# text = 小鳥の背中は白い。
1\t小鳥\t小鳥\tNOUN\t_\t_\t3\tnmod\t_\tSpaceAfter=No
2\tの\tの\tADP\t_\t_\t1\tcase\t_\tSpaceAfter=No
3\t背中\t背中\tNOUN\t_\t_\t5\tnsubj\t_\tSpaceAfter=No
4\tは\tは\tADP\t_\t_\t3\tcase\t_\tSpaceAfter=No
5\t白い\t白い\tADJ\t_\t_\t0\troot\t_\tSpaceAfter=No
6\t。\t。\tPUNCT\t_\t_\t5\tpunct\t_\tSpaceAfter=No

# newdoc id = d2
# text = 猫が鳴く。
1\t猫\t猫\tNOUN\t_\t_\t3\tnsubj\t_\tSpaceAfter=No
2\tが\tが\tADP\t_\t_\t1\tcase\t_\tSpaceAfter=No
3\t鳴く\t鳴く\tVERB\t_\t_\t0\troot\t_\tSpaceAfter=No
4\t。\t。\tPUNCT\t_\t_\t3\tpunct\t_\tSpaceAfter=No

";

const CATALOG: &str = "key: [$n.lemma]\npattern noun_case := (?<n> [upos=NOUN]) [upos=ADP].\n";

/// Replaces the values that differ between two runs of the same query.
fn normalize(text: &str, temp: &Path) -> String {
    let mut text = text.replace(&temp.display().to_string(), "$TMP");
    for (marker, quoted) in [
        ("\"run_id\":", true),
        ("\"elapsed_millis\":", false),
        ("completed in ", false),
    ] {
        let mut normalized = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(at) = rest.find(marker) {
            let value_start = at + marker.len();
            normalized.push_str(&rest[..value_start]);
            let value = &rest[value_start..];
            let (end, replacement) = if !quoted {
                (value.find(|c: char| !c.is_ascii_digit()).unwrap(), "0")
            } else if let Some(quoted) = value.strip_prefix('"') {
                (quoted.find('"').unwrap() + 2, "\"RUN\"")
            } else {
                (0, "")
            };
            normalized.push_str(replacement);
            rest = &value[end..];
        }
        normalized.push_str(rest);
        text = normalized;
    }
    text
}

fn record(golden: &mut String, name: &str, output: &std::process::Output, temp: &Path) {
    writeln!(golden, "== {name}").unwrap();
    writeln!(golden, "exit: {:?}", output.status.code()).unwrap();
    writeln!(golden, "-- stdout").unwrap();
    golden.push_str(&normalize(&String::from_utf8_lossy(&output.stdout), temp));
    writeln!(golden, "-- stderr").unwrap();
    golden.push_str(&normalize(&String::from_utf8_lossy(&output.stderr), temp));
}

#[test]
fn query_run_events_and_argument_errors_match_the_golden_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("two.conllu");
    let corpus = temp.path().join("two.lingcorpus");
    std::fs::write(&input, CONLLU).unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&corpus)
        .arg(&input)
        .assert()
        .success();

    let mut golden = String::new();
    for command in ["matches", "summarize"] {
        for (output_name, output_flags) in [
            ("jsonl", &["--json"][..]),
            ("tsv", &["--tsv"][..]),
            ("human", &[][..]),
        ] {
            for (corpus_name, corpus_args) in [
                ("direct", vec![input.as_os_str()]),
                ("prepared", vec!["--corpus".as_ref(), corpus.as_os_str()]),
            ] {
                let output = lingrep()
                    .arg(command)
                    .args(output_flags)
                    .args(["--color", "never", "--workers", "1", "--pattern", CATALOG])
                    .args(corpus_args)
                    .output()
                    .unwrap();
                record(
                    &mut golden,
                    &format!("{command} {output_name} {corpus_name}"),
                    &output,
                    temp.path(),
                );
            }
        }
    }

    let variants: &[(&str, &[&str])] = &[
        ("matches evidence", &["matches", "--json", "--evidence"]),
        ("matches evidence tsv", &["matches", "--tsv", "--evidence"]),
        (
            "matches publish-attribute",
            &["matches", "--json", "--publish-attribute", "dep.rel"],
        ),
        (
            "matches publish-all-attributes",
            &["matches", "--json", "--publish-all-attributes"],
        ),
        (
            "matches source-metadata",
            &["matches", "--json", "--source-metadata", "@document.id"],
        ),
        ("matches retain", &["matches", "--json", "--retain", "2"]),
        ("matches limit", &["matches", "--json", "--limit", "1"]),
        ("matches raw", &["matches", "--json", "--raw-matches"]),
        (
            "matches trace",
            &["matches", "--json", "--trace-policy", "2"],
        ),
        (
            "summarize by-document",
            &["summarize", "--json", "--by-document"],
        ),
        (
            "summarize by-section",
            &["summarize", "--json", "--by-section"],
        ),
        (
            "summarize by-metadata",
            &["summarize", "--json", "--by-metadata", "@document.id"],
        ),
        (
            "summarize grouping-coverage",
            &["summarize", "--json", "--grouping-coverage"],
        ),
        ("summarize top", &["summarize", "--json", "--top", "1"]),
        (
            "summarize trace",
            &["summarize", "--json", "--trace-policy", "0"],
        ),
        (
            "summarize by-window",
            &["summarize", "--json", "--by-window", "3"],
        ),
    ];
    for (name, args) in variants {
        let output = lingrep()
            .args(*args)
            .args(["--workers", "1", "--pattern", CATALOG, "--corpus"])
            .arg(&corpus)
            .output()
            .unwrap();
        record(
            &mut golden,
            &format!("{name} prepared"),
            &output,
            temp.path(),
        );
    }

    let oversized: &[(&str, &[&str])] = &[
        ("matches", &["matches", "--json"]),
        ("matches human", &["matches"]),
        ("summarize", &["summarize", "--json"]),
        ("summarize human", &["summarize"]),
        (
            "summarize by-window",
            &["summarize", "--json", "--by-window", "3"],
        ),
    ];
    for (name, args) in oversized {
        for (corpus_name, limit, corpus_args) in [
            (
                "prepared",
                "--max-tokenized-bytes",
                vec!["--corpus".as_ref(), corpus.as_os_str()],
            ),
            ("direct", "--max-sentence-bytes", vec![input.as_os_str()]),
        ] {
            let output = lingrep()
                .args(*args)
                .args(["--workers", "1", "--pattern", CATALOG, limit, "20"])
                .args(corpus_args)
                .output()
                .unwrap();
            record(
                &mut golden,
                &format!("oversized {name} {corpus_name}"),
                &output,
                temp.path(),
            );
        }
    }

    let errors: &[(&str, &[&str])] = &[
        ("matches retain human", &["matches", "--retain", "2"]),
        (
            "matches retain tsv evidence",
            &["matches", "--tsv", "--retain", "2", "--evidence"],
        ),
        (
            "matches publish-attribute tsv",
            &["matches", "--tsv", "--publish-attribute", "lemma"],
        ),
        (
            "matches publish-all-attributes human",
            &["matches", "--publish-all-attributes"],
        ),
        ("matches evidence human", &["matches", "--evidence"]),
        (
            "matches evidence source-metadata human",
            &["matches", "--evidence", "--source-metadata", "@document.id"],
        ),
        (
            "matches source-metadata tsv",
            &["matches", "--tsv", "--source-metadata", "@document.id"],
        ),
        (
            "matches sample tsv",
            &["matches", "--tsv", "--sample", "0.5"],
        ),
        (
            "matches sample-blocks human",
            &["matches", "--sample", "0.5", "--sample-blocks"],
        ),
        (
            "matches sample cache",
            &["--json", "matches", "--sample", "0.5", "--cache"],
        ),
        (
            "matches bad where after output errors",
            &["matches", "--retain", "2", "--where", "@@"],
        ),
        ("matches bad where", &["--json", "matches", "--where", "@@"]),
        (
            "summarize by-window human",
            &["summarize", "--by-window", "3"],
        ),
        (
            "summarize grouping-coverage tsv",
            &["summarize", "--tsv", "--grouping-coverage"],
        ),
        (
            "summarize by-document human",
            &["summarize", "--by-document"],
        ),
        (
            "summarize by-section tsv",
            &["summarize", "--tsv", "--by-section"],
        ),
        (
            "summarize by-metadata human",
            &["summarize", "--by-metadata", "@document.id"],
        ),
        (
            "summarize by-metadata bad key",
            &["--json", "summarize", "--by-metadata", "id"],
        ),
        (
            "summarize sample tsv",
            &["summarize", "--tsv", "--sample", "0.5"],
        ),
        (
            "summarize write-table where",
            &[
                "--json",
                "summarize",
                "--write-table",
                "t.table",
                "--where",
                "@document.id = \"d1\"",
            ],
        ),
        (
            "summarize write-table direct",
            &["--json", "summarize", "--write-table", "t.table"],
        ),
        (
            "summarize by-section direct",
            &["--json", "summarize", "--by-section"],
        ),
        (
            "summarize source-metadata bad key",
            &[
                "--json",
                "summarize",
                "--by-document",
                "--source-metadata",
                "@sentence.id",
            ],
        ),
        (
            "summarize by-window direct",
            &["--json", "summarize", "--by-window", "3"],
        ),
    ];
    for (name, args) in errors {
        let output = lingrep_without_dictionary()
            .current_dir(temp.path())
            .args(*args)
            .args(["--pattern", CATALOG])
            .arg(&input)
            .output()
            .unwrap();
        record(&mut golden, &format!("error: {name}"), &output, temp.path());
    }

    if std::env::var_os("LINGREP_BLESS_GOLDEN").is_some() {
        std::fs::write(GOLDEN, &golden).unwrap();
    }
    let expected = std::fs::read_to_string(GOLDEN).unwrap();
    assert!(
        golden == expected,
        "query-run transcript differs from {GOLDEN}; rerun with LINGREP_BLESS_GOLDEN=1 and review the diff"
    );
}

const MODE_GOLDEN: &str = "tests/golden/output-mode-errors.txt";

#[test]
fn output_mode_requirements_match_the_golden_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("two.conllu");
    std::fs::write(&input, CONLLU).unwrap();
    let human: &[&str] = &[];
    let tsv: &[&str] = &["--tsv"];
    let json: &[&str] = &["--json"];
    let query_flags: &[(&str, &[&str], &[&[&str]])] = &[
        ("matches", &["--retain", "2"], &[human, tsv]),
        ("matches", &["--publish-attribute", "lemma"], &[human, tsv]),
        ("matches", &["--publish-all-attributes"], &[human, tsv]),
        ("matches", &["--evidence"], &[human]),
        (
            "matches",
            &["--source-metadata", "@document.id"],
            &[human, tsv],
        ),
        (
            "matches",
            &[
                "--sample",
                "0.5",
                "--sample-blocks",
                "--corpus",
                "c.lingcorpus",
            ],
            &[human, tsv],
        ),
        ("matches", &["--sample", "0.5"], &[tsv]),
        ("matches", &["--align-hits"], &[json, tsv]),
        ("matches", &["--morpheme-separator", "/"], &[json, tsv]),
        ("matches", &["--context-color-depth", "3"], &[json, tsv]),
        ("matches", &["--context-color-theme", "dark"], &[json, tsv]),
        ("matches", &["--tsv"], &[json]),
        ("summarize", &["--grouping-coverage"], &[human, tsv]),
        ("summarize", &["--by-document"], &[human, tsv]),
        ("summarize", &["--by-section"], &[human, tsv]),
        (
            "summarize",
            &["--by-metadata", "@document.id"],
            &[human, tsv],
        ),
        ("summarize", &["--by-window", "3"], &[human, tsv]),
        (
            "summarize",
            &[
                "--sample",
                "0.5",
                "--sample-blocks",
                "--corpus",
                "c.lingcorpus",
            ],
            &[human, tsv],
        ),
        ("summarize", &["--sample", "0.5"], &[tsv]),
        ("summarize", &["--tsv"], &[json]),
    ];
    let mut golden = String::new();
    for (command, flags, modes) in query_flags {
        for mode in *modes {
            let output = lingrep_without_dictionary()
                .current_dir(temp.path())
                .arg(command)
                .args(*mode)
                .args(*flags)
                .args(["--pattern", CATALOG])
                .args((!flags.contains(&"--corpus")).then_some(&input))
                .output()
                .unwrap();
            let name = format!("{command} {} {}", mode.join(" "), flags.join(" "));
            record(&mut golden, name.trim(), &output, temp.path());
        }
    }
    let other: &[(&str, &[&str])] = &[
        (
            "table by-document",
            &[
                "table",
                "--pattern",
                "pattern p := [].",
                "--by-document",
                "--corpus",
                "c.lingcorpus",
                "t.table",
            ],
        ),
        (
            "table by-metadata",
            &[
                "table",
                "--pattern",
                "pattern p := [].",
                "--by-metadata",
                "@document.id",
                "--entry",
                "p=k",
                "--corpus",
                "c.lingcorpus",
                "t.table",
            ],
        ),
        (
            "tokenize json output-format",
            &[
                "--json",
                "tokenize",
                "--output-format",
                "conllu",
                "two.conllu",
            ],
        ),
        (
            "tokenize json tsv",
            &["--json", "tokenize", "--tsv", "two.conllu"],
        ),
        (
            "coverage json tsv",
            &["--json", "coverage", "--tsv", "two.conllu"],
        ),
        (
            "corpus inventory json tsv",
            &["--json", "corpus", "inventory", "--tsv", "two.conllu"],
        ),
    ];
    for (name, args) in other {
        let output = lingrep_without_dictionary()
            .current_dir(temp.path())
            .args(*args)
            .output()
            .unwrap();
        record(&mut golden, name, &output, temp.path());
    }

    if std::env::var_os("LINGREP_BLESS_GOLDEN").is_some() {
        std::fs::write(MODE_GOLDEN, &golden).unwrap();
    }
    let expected = std::fs::read_to_string(MODE_GOLDEN).unwrap();
    assert!(
        golden == expected,
        "output-mode transcript differs from {MODE_GOLDEN}; rerun with LINGREP_BLESS_GOLDEN=1 and review the diff"
    );
}
