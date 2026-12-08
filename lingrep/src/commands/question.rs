//! `ling question run`: answer a saved question with `matches` or `summarize`.

use std::ffi::OsString;

use lingrep_cli_common::protocol::question::Question;

use super::CommandOutcome;
use crate::cli::{Cli, ExecutionCliConfig, QuestionRunArgs};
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

    let name = &question.corpus.name;
    let reference = crate::corpus_store::Reference::parse(name)
        .filter(|reference| reference.analysis.is_none())
        .ok_or_else(|| CliError::InvalidArgs(format!("'{name}' cannot name a corpus")))?;
    let Some(artifact) = crate::corpus_store::resolve(&reference, config, terminal, cli.output)?
    else {
        return Ok(CommandOutcome::Cancelled);
    };
    let artifact = artifact.into_path();
    if let Some(asked) = &question.corpus.analysis {
        let found = crate::corpus_store::analysis_of(&artifact)?;
        if !found.eq_ignore_ascii_case(asked) {
            return Err(CliError::Corpus(format!(
                "the question was asked of analysis {asked}, but corpus '{name}' now has analysis \
                 {found}; its source or analysis settings changed since the question was saved"
            )));
        }
    }

    let mut command: Vec<OsString> = vec![
        "ling".into(),
        if args.summarize {
            "summarize"
        } else {
            "matches"
        }
        .into(),
        "--pattern".into(),
        question.catalogue.source.into(),
        "--corpus".into(),
        artifact.into(),
    ];
    if let Some(clause) = question.scope {
        command.extend(["--where".into(), clause.into()]);
    }
    if let Some(overlaps) = question.overlaps {
        command.extend(["--overlaps".into(), overlaps.into()]);
    }
    match cli.output {
        OutputMode::Jsonl => command.push("--json".into()),
        OutputMode::Tsv => command.push("--tsv".into()),
        OutputMode::Human => {}
    }
    command.extend(args.options.iter().map(OsString::from));
    let lowered =
        Cli::try_parse_from(command).map_err(|error| CliError::InvalidArgs(error.to_string()))?;
    let config = lowered.execution_config()?;
    super::dispatch(&lowered, &config, terminal)
}
