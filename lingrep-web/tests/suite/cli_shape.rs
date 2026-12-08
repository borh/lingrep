//! Shape test for lingrep-web's shared CLI vocabulary migration.
//!
//! `Args` must flatten `lingrep-cli-common`'s `DictArgs`/`CorpusInputArgs`: `--dict`
//! is renamed `--dict-path` (short `-d` retained), `--corpus`/`-c` is
//! renamed `--input`/`-i`. The long flag `--corpus` is later reused (task B2)
//! for `NAME=PATH` multi-corpus declarations, so only the short `-c` alias
//! stays rejected; see `corpus_flag_now_declares_additional_corpora`.

use std::fs;

use clap::Parser;
use lingrep_web::Args;
use lingrep_web::corpus_set::CorpusName;
use lingrep_web::state::{Config, DetailLimits};
use tempfile::tempdir;

#[test]
fn dict_path_and_input_parse() {
    let args = Args::try_parse_from(["lingrep-web", "--dict-path", "d", "--input", "c.jsonl"])
        .expect("--dict-path and --input should parse");

    assert_eq!(
        args.dict.dict_path.as_deref(),
        Some(std::path::Path::new("d"))
    );
    assert_eq!(
        args.input.input.as_deref().and_then(|p| p.to_str()),
        Some("c.jsonl")
    );
}

#[test]
fn corpus_flag_now_declares_additional_corpora() {
    let args = Args::try_parse_from(["lingrep-web", "-d", "d", "--corpus", "sci=c.jsonl"])
        .expect("--corpus NAME=PATH should parse");
    assert_eq!(args.corpus, vec!["sci=c.jsonl".to_string()]);

    let malformed = Args::try_parse_from(["lingrep-web", "-d", "d", "--corpus", "c.jsonl"])
        .expect("clap admits any string; the shape is validated separately");
    assert!(
        lingrep_web::cli::declared_corpora(&malformed)
            .unwrap_err()
            .contains("KEY=PATH")
    );
}

/// A value spelled as a corpus name is served from the record `ling` keeps,
/// and a name without a record is an error, not a path.
#[test]
fn corpus_flag_reads_named_corpora_from_the_record() {
    use lingrep_core::token_match::TokenInfo;

    let fixture = crate::v6_support::build_artifact(vec![(
        "a.md",
        0,
        false,
        vec![vec![TokenInfo::default().with_orth("猫")]],
    )]);
    let analysis = lingrep_corpus::format_identity(
        crate::v6_support::open_artifact(&fixture)
            .analysis_identity()
            .as_bytes(),
    );
    let names = tempdir().unwrap();
    fs::write(
        names.path().join("猫の本.jsonl"),
        serde_json::json!({
            "schema": "lingrep.corpus-resolution/v1",
            "at_unix_seconds": 0,
            "analysis": analysis,
            "artifact": fixture.path,
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    let declare = |value: &str| {
        let args = Args::try_parse_from(["lingrep-web", "-d", "d", "--corpus", value]).unwrap();
        lingrep_web::cli::declared_corpora_in(&args, Some(names.path()))
    };

    let pinned = format!(
        "books=猫の本@{}",
        analysis.chars().take(12).collect::<String>()
    );
    for value in ["books=猫の本", pinned.as_str()] {
        let declared = declare(value).unwrap();
        assert_eq!(declared[0].0.as_str(), "books");
        assert_eq!(declared[0].1, fixture.path);
    }

    let unknown = declare("essays").unwrap_err();
    assert!(
        unknown.contains("'essays' has no record") && unknown.contains("./essays"),
        "{unknown}"
    );
    assert_eq!(
        declare("猫の本").unwrap_err(),
        "--corpus \"猫の本\": a bare NAME is also its URL key, which must match \
         [A-Za-z0-9_-]{1,64} and not be 'default'; write --corpus KEY=猫の本"
    );

    // `ling` and the service reject a line in a schema this release does not
    // read.
    let future = names.path().join("future.jsonl");
    fs::write(
        &future,
        serde_json::json!({
            "schema": "lingrep.corpus-resolution/v2",
            "at_unix_seconds": 0,
            "analysis": analysis,
            "artifact": fixture.path,
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    assert_eq!(
        declare("future").unwrap_err(),
        format!(
            "--corpus \"future\": {}:1: unsupported record schema \
             'lingrep.corpus-resolution/v2'; this release reads lingrep.corpus-resolution/v1; \
             write ./future to serve a path",
            future.display()
        )
    );
}

/// A two-file Markdown directory is a first-class corpus input: with no
/// `--input-format`, the shared resolver infers Markdown and startup
/// validation accepts it (rather than rejecting the directory as a single
/// file).
#[test]
fn startup_validation_accepts_a_markdown_directory_without_input_format() {
    let directory = tempdir().unwrap();
    fs::write(
        directory.path().join("a.md"),
        "一。
",
    )
    .unwrap();
    fs::write(
        directory.path().join("b.md"),
        "二。
",
    )
    .unwrap();
    let dictionary = directory.path().join("dict.dic.zst");
    fs::write(&dictionary, []).unwrap();

    let args = Args::try_parse_from([
        "lingrep-web",
        "--dict-path",
        dictionary.to_str().unwrap(),
        "--input",
        directory.path().to_str().unwrap(),
    ])
    .expect("a directory --input should parse");

    let input_path = args.input.input.clone().expect("--input directory");
    let config = Config {
        dict_path: Some(dictionary.display().to_string()),
        corpora: vec![(CorpusName::default_key(), input_path, "d".to_owned())],
        max_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
        detail_limits: DetailLimits { max_kwic: 1_000 },
        input_format: args.input.input_format,
        markdown: args.markdown.resolve().expect("flags resolve"),
    };

    config
        .validate()
        .expect("startup validation should accept a Markdown directory");
}

/// `--input-format` overrides the inferred format and flows into the resolved
/// read config (so a `.txt` corpus can be forced to JSONL, for example).
#[test]
fn input_format_override_is_carried_on_the_args() {
    let args = Args::try_parse_from([
        "lingrep-web",
        "-d",
        "d",
        "-i",
        "c.txt",
        "--input-format",
        "jsonl",
    ])
    .expect("--input-format should parse alongside --input");

    assert_eq!(
        args.input.input_format,
        Some(lingrep_core::corpus::CorpusFormat::Jsonl)
    );
}
