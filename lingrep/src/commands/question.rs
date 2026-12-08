//! `ling question run`: answer a saved question with `matches` or `summarize`.

use std::ffi::OsString;

use lingrep_cli_common::protocol::question::Question;

use super::CommandOutcome;
use crate::cli::{Cli, Command, ExecutionCliConfig, QuestionRunArgs};
use crate::error::CliError;
use crate::presentation::OutputMode;
use crate::terminal::TerminalArbiter;

pub fn run(
    args: &QuestionRunArgs,
    cli: &Cli,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
) -> Result<CommandOutcome, CliError> {
    let bytes = std::fs::read(&args.file).map_err(CliError::Io)?;
    let question = Question::from_json(&bytes)
        .map_err(|error| CliError::InvalidArgs(format!("{}: {error}", args.file.display())))?;

    let asked = question.corpus.as_ref();
    for (field, set) in [
        ("catalog.pattern", question.catalog.pattern.is_some()),
        (
            "corpus.document",
            asked.is_some_and(|corpus| corpus.document.is_some()),
        ),
        ("vectors_blake3", question.vectors_blake3.is_some()),
    ] {
        if set {
            return Err(CliError::InvalidArgs(format!(
                "{}: the question sets `{field}`, which `ling question run` cannot apply; \
                 answering without it would answer a different question",
                args.file.display()
            )));
        }
    }

    if question.contrast.is_some() {
        // A contrast reads a count table, and a count table counts every
        // sentence of every document.
        for (field, set) in [
            ("group_by", question.group_by.is_some()),
            ("sample", question.sample.is_some()),
            ("exclude_sentences", question.exclude_sentences.is_some()),
        ] {
            if set {
                return Err(CliError::InvalidArgs(format!(
                    "{}: a contrast compares whole documents, so the question cannot also set \
                     `{field}`",
                    args.file.display()
                )));
            }
        }
        if args.summarize {
            return Err(CliError::InvalidArgs(
                "a contrast question is answered by `ling contrast`; drop --summarize".to_owned(),
            ));
        }
        if cli.output == OutputMode::Tsv {
            return Err(CliError::InvalidArgs(
                "`ling contrast` has no TSV output; use --json".to_owned(),
            ));
        }
    }

    // `--corpus` replaces the question's corpus and the analysis it was asked
    // of. Sentence ordinals count one analysis, so a question that excludes
    // sentences keeps its recorded analysis whichever corpus is given.
    let recorded = asked.and_then(|corpus| corpus.analysis.as_deref());
    let required = match (&args.corpus, &question.exclude_sentences) {
        (None, _) => recorded,
        (Some(_), None) => None,
        (Some(_), Some(_)) => recorded,
    };
    if question.exclude_sentences.is_some() && required.is_none() {
        return Err(CliError::InvalidArgs(format!(
            "{}: `exclude_sentences` needs `corpus.analysis`, which says what the ordinals count",
            args.file.display()
        )));
    }
    let Some(corpus) = args
        .corpus
        .as_deref()
        .or(asked.map(|corpus| corpus.name.as_str()))
    else {
        return Err(CliError::InvalidArgs(format!(
            "{}: the question names no corpus; give one with --corpus",
            args.file.display()
        )));
    };
    let artifact = match crate::corpus_store::Reference::parse(corpus) {
        Some(reference) => {
            let Some(artifact) =
                crate::corpus_store::resolve(&reference, config, terminal, cli.output)?
            else {
                return Ok(CommandOutcome::Cancelled);
            };
            artifact.into_path()
        }
        None if args.corpus.is_some() => std::path::PathBuf::from(corpus),
        None => {
            return Err(CliError::InvalidArgs(format!(
                "'{corpus}' cannot name a corpus"
            )));
        }
    };
    if let Some(required) = required {
        let found = crate::corpus_store::analysis_of(&artifact)?;
        if !found.eq_ignore_ascii_case(required) {
            return Err(CliError::Corpus(format!(
                "the question was asked of analysis {required}, but corpus '{corpus}' has analysis \
                 {found}; its source or analysis settings differ from when the question was saved"
            )));
        }
    }

    // The exclusion list reaches `matches` as the file `--exclude-sentences`
    // reads, which names the analysis its ordinals belong to.
    let exclusions = match (&question.exclude_sentences, required) {
        (Some(ordinals), Some(analysis)) => {
            let mut file = tempfile::NamedTempFile::new().map_err(CliError::Io)?;
            serde_json::to_writer(
                &mut file,
                &serde_json::json!({
                    "analysis_identity": analysis.to_ascii_lowercase(),
                    "sentence_ordinals": ordinals,
                }),
            )
            .map_err(|error| CliError::Io(error.into()))?;
            Some(file)
        }
        _ => None,
    };

    let source = lingrep_core::fsm::normalize_inline_pattern(&question.catalog.source);
    if let Some(contrast) = question.contrast {
        return contrast_answer(
            &source,
            &artifact,
            question.scope.as_deref(),
            question.overlaps.as_deref(),
            contrast.versus.as_deref(),
            args,
            cli,
            terminal,
        );
    }

    let mut command: Vec<OsString> = vec![
        "ling".into(),
        if args.summarize || question.group_by.is_some() {
            "summarize"
        } else {
            "matches"
        }
        .into(),
        "--pattern".into(),
        source.into(),
        "--corpus".into(),
        artifact.into(),
    ];
    if let Some(clause) = question.scope {
        command.extend(["--where".into(), clause.into()]);
    }
    if let Some(overlaps) = question.overlaps {
        command.extend(["--overlaps".into(), overlaps.into()]);
    }
    if let Some(sample) = &question.sample {
        command.push(format!("--sample={:.6}", f64::from(sample.rate_per_million) / 1e6).into());
        command.push(format!("--sample-seed={}", sample.seed).into());
        if sample.blocks {
            command.push("--sample-blocks".into());
        }
    }
    if let Some(file) = &exclusions {
        command.extend(["--exclude-sentences".into(), file.path().into()]);
    }
    {
        use lingrep_cli_common::protocol::question::GroupBy;
        match &question.group_by {
            None => {}
            Some(GroupBy::Document) => command.push("--by-document".into()),
            Some(GroupBy::Section) => command.push("--by-section".into()),
            Some(GroupBy::TokenWidth) => command.push("--by-token-width".into()),
            Some(GroupBy::Span { span }) => command.push(format!("--by-span={span}").into()),
            Some(GroupBy::Window { sentences }) => {
                command.push(format!("--by-window={sentences}").into());
            }
            Some(GroupBy::Metadata { key }) => command.push(format!("--by-metadata={key}").into()),
        }
    }
    match cli.output {
        OutputMode::Jsonl => command.push("--json".into()),
        OutputMode::Tsv => command.push("--tsv".into()),
        OutputMode::Human => {}
    }
    command.extend(args.options.iter().map(OsString::from));
    let mut lowered =
        Cli::try_parse_from(command).map_err(|error| CliError::InvalidArgs(error.to_string()))?;
    whole_catalog(&mut lowered);
    let config = lowered.execution_config()?;
    super::dispatch(&lowered, &config, terminal)
}

/// Reads the lowered command's `--pattern` text as a complete catalog. A
/// question's catalog may publish several patterns; `--pattern` text typed
/// on a command line may publish one.
fn whole_catalog(cli: &mut Cli) {
    let catalog = match &mut cli.command {
        Command::Matches(args) => &mut args.catalog,
        Command::Summarize(args) => &mut args.catalog,
        Command::Contrast(args) => &mut args.catalog,
        _ => return,
    };
    catalog.catalog_text = catalog.pattern.take();
}

/// Writes the count table `ling contrast` reads, then answers with it.
#[allow(clippy::too_many_arguments)]
fn contrast_answer(
    source: &str,
    artifact: &std::path::Path,
    scope: Option<&str>,
    overlaps: Option<&str>,
    versus: Option<&str>,
    args: &QuestionRunArgs,
    cli: &Cli,
    terminal: &TerminalArbiter,
) -> Result<CommandOutcome, CliError> {
    let directory = tempfile::tempdir().map_err(CliError::Io)?;
    let table = directory.path().join("question.lingtable");
    // `summarize --write-table` writes its own records to standard output, so
    // it runs as a child whose standard output is discarded; only the
    // contrast is the answer.
    let mut step = std::process::Command::new(std::env::current_exe().map_err(CliError::Io)?);
    let catalog = directory.path().join("inline.lx");
    std::fs::write(&catalog, source).map_err(CliError::Io)?;
    step.args(["summarize", "--write-table"])
        .arg(&table)
        .arg("--patterns")
        .arg(&catalog)
        .arg("--corpus")
        .arg(artifact);
    if let Some(overlaps) = overlaps {
        step.args(["--overlaps", overlaps]);
    }
    let status = step
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(CliError::Io)?;
    if !status.success() {
        return Err(CliError::Corpus(format!(
            "writing the count table for the contrast failed ({status})"
        )));
    }

    let mut command: Vec<OsString> = vec![
        "ling".into(),
        "contrast".into(),
        "--table".into(),
        table.into(),
        "--pattern".into(),
        source.into(),
        "--corpus".into(),
        artifact.into(),
    ];
    if let Some(clause) = scope {
        command.extend(["--where".into(), clause.into()]);
    }
    if let Some(clause) = versus {
        command.extend(["--versus".into(), clause.into()]);
    }
    if cli.output == OutputMode::Jsonl {
        command.push("--json".into());
    }
    command.extend(args.options.iter().map(OsString::from));
    let mut lowered =
        Cli::try_parse_from(command).map_err(|error| CliError::InvalidArgs(error.to_string()))?;
    whole_catalog(&mut lowered);
    let config = lowered.execution_config()?;
    super::dispatch(&lowered, &config, terminal)
}
