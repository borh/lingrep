// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::unwrap_used)]

//! `attribute_unobserved` and `relation_label_unobserved` warnings of
//! `ling matches` and `ling summarize`.

use std::path::Path;

use serde_json::Value;
use tempfile::TempDir;

use crate::dependency_evidence::write;
use crate::support::{assert_success, lingrep, parse_jsonl};

const CORPUS: &str = "\
# sent_id = one
# text = She reads books.
1\tShe\tshe\tPRON\t_\tNumber=Sing\t2\tnsubj\t2:nsubj\t_
2\treads\tread\tVERB\t_\tNumber=Sing\t0\troot\t0:root\t_
3\tbooks\tbook\tNOUN\t_\tNumber=Plur\t2\tobj\t2:obj\tSpaceAfter=No
4\t.\t.\tPUNCT\t_\t_\t2\tpunct\t2:punct\t_

# sent_id = two
# text = He wants to sleep.
1\tHe\the\tPRON\t_\tNumber=Sing\t2\tnsubj\t2:nsubj|4:nsubj:xsubj\t_
2\twants\twant\tVERB\t_\tNumber=Sing\t0\troot\t0:root\t_
3\tto\tto\tPART\t_\t_\t4\tmark\t4:mark\t_
4\tsleep\tsleep\tVERB\t_\t_\t2\txcomp\t2:xcomp\tSpaceAfter=No
5\t.\t.\tPUNCT\t_\t_\t2\tpunct\t2:punct\t_

";

/// The `(code, message)` of each warning that `command` writes for `catalog` over [`CORPUS`].
fn warnings(command: &[&str], catalog: &str) -> Vec<(String, String)> {
    let directory = TempDir::new().unwrap();
    let input = write(directory.path(), "corpus.conllu", CORPUS);
    warnings_over(command, catalog, &input)
}

fn warnings_over(command: &[&str], catalog: &str, input: &Path) -> Vec<(String, String)> {
    let output = lingrep()
        .arg("--json")
        .args(command)
        .args(["--pattern", catalog])
        .arg(input)
        .output()
        .unwrap();
    assert_success(&output);
    parse_jsonl(&output.stderr)
        .into_iter()
        .filter(|event: &Value| event["data"]["severity"] == "warning")
        .map(|event| {
            (
                event["data"]["code"].as_str().unwrap().to_owned(),
                event["data"]["message"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn codes(warnings: &[(String, String)]) -> Vec<&str> {
    warnings.iter().map(|(code, _)| code.as_str()).collect()
}

#[test]
fn a_conllu_key_without_a_value_on_any_scanned_word_is_reported() {
    for (catalog, key) in [
        ("p := [misc.spaceafter=No].", "misc.spaceafter"),
        ("p := [feat.Numbr has Sing].", "feat.Numbr"),
        ("p := [miscset.tag has a].", "miscset.tag"),
        ("p := [featvalue.numbr=Sing].", "featvalue.numbr"),
    ] {
        for command in [&["matches", "--limit", "all"][..], &["summarize"]] {
            let found = warnings(command, catalog);
            assert_eq!(
                codes(&found),
                ["attribute_unobserved"],
                "{catalog}: {found:?}"
            );
            let message = &found[0].1;
            assert!(message.contains(&format!("`{key}`")), "{message}");
            assert!(message.contains("`p`"), "{message}");
        }
    }
}

#[test]
fn observed_keys_and_labels_are_not_reported() {
    for catalog in [
        "p := [misc.space.after=No].",
        "p := [misc.space.after=Yes].",
        "p := [feat.Number has Dual].",
        "p := v:[upos=VERB] where $v -[obj]-> o:[].",
        "p := v:[upos=VERB] where $v -[*]-> o:[].",
        "p := v:[upos=VERB] where $v -[family(nsubj)]-> o:[].",
        "p := v:[upos=VERB] where $v -[enhanced family(nsubj)]-> o:[].",
        "p := v:[upos=VERB] where $v -[enhanced nsubj:xsubj]-> o:[].",
        "p := v:[upos=VERB] where $v -[enhanced nsubj:*]-> o:[].",
        "p := v:[upos=VERB] where $v -[path(xcomp* obj)]-> o:[].",
        "p := v:[upos=VERB] where $v -[+ xcomp last mark]-> o:[].",
    ] {
        let found = warnings(&["matches", "--limit", "all"], catalog);
        assert!(found.is_empty(), "{catalog}: {found:?}");
    }
}

#[test]
fn an_exact_relation_label_on_no_scanned_edge_is_reported_per_layer() {
    for (catalog, label, layer) in [
        (
            "p := v:[upos=VERB] where $v -[dobj]-> o:[].",
            "dobj",
            "basic",
        ),
        ("p := [upos=VERB] -[dobj]-> _.", "dobj", "basic"),
        (
            "p := v:[upos=VERB] where not $v -[dobj]-> _.",
            "dobj",
            "basic",
        ),
        (
            "p := v:[upos=VERB] where count($v -[dobj]-> []) as $n.",
            "dobj",
            "basic",
        ),
        (
            "p := v:[upos=VERB] where $v -[path(xcomp* dobj)]-> o:[].",
            "dobj",
            "basic",
        ),
        (
            "p := v:[upos=VERB] where $v -[+ xcomp last dobj]-> o:[].",
            "dobj",
            "basic",
        ),
        (
            "p := v:[upos=VERB] measure count($v -[dobj]-> []) as $n.",
            "dobj",
            "basic",
        ),
        (
            "p := v:[upos=VERB] where $v -[enhanced nsubj:xsub]-> o:[].",
            "nsubj:xsub",
            "enhanced",
        ),
        (
            "p := v:[upos=VERB] where $v -[nsubj:*]-> o:[].",
            "nsubj:*",
            "basic",
        ),
        (
            "p := v:[upos=VERB] where $v -[family(nsub)]-> o:[].",
            "family(nsub)",
            "basic",
        ),
        // `nsubj:xsubj` occurs in DEPS only.
        (
            "p := v:[upos=VERB] where $v -[nsubj:xsubj]-> o:[].",
            "nsubj:xsubj",
            "basic",
        ),
    ] {
        for command in [&["matches", "--limit", "all"][..], &["summarize"]] {
            let found = warnings(command, catalog);
            assert_eq!(
                codes(&found),
                ["relation_label_unobserved"],
                "{catalog}: {found:?}"
            );
            let message = &found[0].1;
            assert!(message.contains(&format!("`{label}`")), "{message}");
            assert!(message.contains(layer), "{message}");
            assert!(message.contains("`p`"), "{message}");
        }
    }
}

#[test]
fn enhanced_labels_are_not_reported_over_a_corpus_without_enhanced_edges() {
    let directory = TempDir::new().unwrap();
    let input = write(
        directory.path(),
        "basic.conllu",
        "1\tShe\tshe\tPRON\t_\t_\t2\tnsubj\t_\t_\n2\treads\tread\tVERB\t_\t_\t0\troot\t_\t_\n\n",
    );
    let reported = warnings_over(
        &["matches"],
        "p := v:[upos=VERB] where $v -[enhanced nsubj:xsubj]-> d:[], $v -[dobj]-> _.",
        &input,
    );
    let unobserved: Vec<_> = reported
        .iter()
        .filter(|(code, _)| code == "relation_label_unobserved")
        .collect();
    assert_eq!(unobserved.len(), 1, "{reported:?}");
    assert!(unobserved[0].1.contains("`dobj`"), "{reported:?}");
}

#[test]
fn one_warning_names_every_definition_that_references_the_label() {
    let found = warnings(
        &["matches", "--limit", "all"],
        "p := v:[upos=VERB] where $v -[dobj|obj]-> o:[].\n\
         q := v:[upos=VERB] where $v -[dobj]-> _.",
    );
    assert_eq!(codes(&found), ["relation_label_unobserved"], "{found:?}");
    assert!(found[0].1.contains("`p`") && found[0].1.contains("`q`"));
}

#[test]
fn a_label_outside_the_selected_sentences_is_missing_only_from_the_scan() {
    let catalog = "p := v:[upos=VERB] where $v -[xcomp]-> o:[].";
    assert!(warnings(&["summarize"], catalog).is_empty());
    let found = warnings(
        &["summarize", "--where", "@sentence.sent_id = one"],
        catalog,
    );
    assert_eq!(codes(&found), ["relation_label_unobserved"]);
    assert!(found[0].1.contains("scanned sentences"), "{found:?}");
}

#[test]
fn a_limited_or_sampled_run_reports_nothing() {
    for catalog in [
        "p := [misc.spaceafter=No] | [upos=PRON].",
        "p := v:[upos=VERB] where $v -[dobj|nsubj]-> o:[].",
    ] {
        for command in [
            &["matches", "--limit", "1"][..],
            &["matches", "--limit", "all", "--sample", "0.99"],
            &["summarize", "--sample", "0.99"],
        ] {
            let found = warnings(command, catalog);
            assert!(found.is_empty(), "{catalog} {command:?}: {found:?}");
        }
    }
}

#[test]
fn a_prepared_corpus_reports_the_same_warnings() {
    let directory = TempDir::new().unwrap();
    let input = write(directory.path(), "corpus.conllu", CORPUS);
    let artifact = directory.path().join("corpus.lingcorpus");
    crate::support::build_corpus(&input, &artifact);
    for (catalog, code) in [
        ("p := [misc.spaceafter=No].", "attribute_unobserved"),
        (
            "p := v:[upos=VERB] where $v -[dobj]-> o:[].",
            "relation_label_unobserved",
        ),
        (
            "p := v:[upos=VERB] where $v -[enhanced nsubj:xsub]-> o:[].",
            "relation_label_unobserved",
        ),
    ] {
        let output = lingrep()
            .args(["--json", "matches", "--limit", "all", "--pattern", catalog])
            .arg("--corpus")
            .arg(&artifact)
            .output()
            .unwrap();
        assert_success(&output);
        let found: Vec<String> = parse_jsonl(&output.stderr)
            .into_iter()
            .filter(|event| event["data"]["severity"] == "warning")
            .map(|event| event["data"]["code"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(found, [code], "{catalog}");
    }
}

#[test]
fn a_label_on_a_sentence_without_the_tested_lemma_counts_as_observed_in_a_prepared_corpus() {
    let directory = TempDir::new().unwrap();
    let input = write(directory.path(), "corpus.conllu", CORPUS);
    let artifact = directory.path().join("corpus.lingcorpus");
    crate::support::build_corpus(&input, &artifact);
    for catalog in [
        "p := v:[lemma=read] where $v -[xcomp]-> _.",
        "p := v:[lemma=absent] where $v -[obj]-> _.",
    ] {
        let output = lingrep()
            .args(["--json", "matches", "--limit", "all", "--pattern", catalog])
            .arg("--corpus")
            .arg(&artifact)
            .output()
            .unwrap();
        assert_success(&output);
        let found: Vec<Value> = parse_jsonl(&output.stderr)
            .into_iter()
            .filter(|event| event["data"]["severity"] == "warning")
            .collect();
        assert!(found.is_empty(), "{catalog}: {found:?}");
    }
}
