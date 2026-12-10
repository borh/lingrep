//! `ling question run`: answer a saved question with `matches`, `summarize`
//! or `contrast`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use clap::{CommandFactory as _, ValueEnum as _};
use lingrep_cli_common::corpus_names::{Reference, recorded_artifact};
use lingrep_cli_common::protocol::question::{CorpusReference, Question};

use super::CommandOutcome;
use crate::cli::{Cli, Command, ExecutionCliConfig, QuestionInitArgs, QuestionRunArgs};
use crate::error::CliError;
use crate::presentation::OutputMode;
use crate::terminal::TerminalArbiter;

pub fn init(args: &QuestionInitArgs, mode: OutputMode) -> Result<CommandOutcome, CliError> {
    use lingrep_cli_common::protocol::question::{Catalog, QUESTION_V2};
    use std::io::{self, Write as _};

    let question = Question {
        format: QUESTION_V2.into(),
        catalog: Catalog {
            source: args.pattern.clone(),
            pattern: None,
        },
        corpus: None,
        scope: None,
        overlaps: None,
        vectors_blake3: None,
        sample: None,
        exclude_sentences: None,
        group_by: None,
        contrast: None,
        presentation: None,
    };
    let mut writer = io::stdout().lock();
    if mode == OutputMode::Jsonl {
        crate::protocol::write_jsonl(&mut writer, &question)?;
    } else {
        let json = serde_json::to_string_pretty(&question)
            .map_err(|error| CliError::Parse(error.to_string()))?;
        writeln!(writer, "{json}").map_err(CliError::stdout)?;
    }
    writer.flush().map_err(CliError::stdout)?;
    Ok(CommandOutcome::Success)
}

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
    let document = asked.and_then(|corpus| corpus.document);
    let vectors = vector_digest(&question)?;
    if document.is_some()
        && question
            .scope
            .as_ref()
            .is_some_and(|scope| !scope.trim().is_empty())
    {
        return Err(CliError::InvalidArgs(
            "`corpus.document` selects a single document and cannot be combined with `where`"
                .into(),
        ));
    }

    if question.contrast.is_some() {
        if question.overlaps.is_some() {
            return Err(CliError::InvalidArgs(format!(
                "{}: a contrast question cannot set `overlaps`. Set overlap policy in the catalog.",
                args.file.display()
            )));
        }
        for (field, set) in [
            ("group_by", question.group_by.is_some()),
            ("sample", question.sample.is_some()),
            ("exclude_sentences", question.exclude_sentences.is_some()),
            ("catalog.pattern", question.catalog.pattern.is_some()),
            ("corpus.document", document.is_some()),
            ("vectors_blake3", vectors.is_some()),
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
        if args.options.iter().any(|option| option == "--tsv") {
            return Err(CliError::InvalidArgs(
                "`ling contrast` has no TSV output; use --json".to_owned(),
            ));
        }
    }
    let subcommand = if question.contrast.is_some() {
        "contrast"
    } else if args.summarize || question.group_by.is_some() {
        "summarize"
    } else {
        "matches"
    };
    if args.save_match_set.is_some()
        && (subcommand != "matches"
            || question.sample.is_some()
            || question.exclude_sentences.is_some())
    {
        return Err(CliError::InvalidArgs(
            "saving a match set requires a matching question without sampling or sentence exclusions".into(),
        ));
    }
    reject_answer_options(subcommand, &args.options)?;

    let recorded = asked.and_then(|corpus| corpus.analysis.as_deref());
    if args.pinned_corpus.is_some() && recorded.is_none() {
        return Err(CliError::InvalidArgs(
            "--pinned-corpus requires corpus.analysis in the question".into(),
        ));
    }
    let required = if args.retarget_corpus.is_none()
        || question.exclude_sentences.is_some()
        || document.is_some()
    {
        recorded
    } else {
        None
    };
    if document.is_some() && required.is_none() {
        return Err(CliError::InvalidArgs(
            "`corpus.document` needs `corpus.analysis`, which identifies the document's artifact"
                .into(),
        ));
    }
    if question.exclude_sentences.is_some() && required.is_none() {
        return Err(CliError::InvalidArgs(format!(
            "{}: `exclude_sentences` needs `corpus.analysis`, which says what the ordinals count",
            args.file.display()
        )));
    }
    let supplied = args
        .corpus
        .as_deref()
        .or(args.pinned_corpus.as_deref())
        .or(args.retarget_corpus.as_deref());
    let Some(corpus) = supplied.or(asked.map(|corpus| corpus.name.as_str())) else {
        return Err(CliError::InvalidArgs(format!(
            "{}: the question names no corpus; give one with --corpus",
            args.file.display()
        )));
    };
    let color = format!(
        "--color={}",
        cli.color
            .to_possible_value()
            .map_or_else(|| "auto".to_owned(), |value| value.get_name().to_owned())
    );
    #[cfg(feature = "web")]
    if supplied.is_none()
        && required.is_some()
        && subcommand != "contrast"
        && args
            .options
            .iter()
            .any(|option| option == "--link" || option.starts_with("--link="))
    {
        let lowered = matching_command(
            args,
            &question,
            subcommand,
            &color,
            Path::new(corpus),
            None,
            cli.output == OutputMode::Jsonl,
        )?;
        if super::link::remote_requested(&lowered) {
            reject_saving_link(args)?;
            return super::link::run_question(&lowered, question, None, terminal);
        }
    }
    let reference = Reference::parse(corpus);
    let pinned = match (&reference, required) {
        (Some(reference), Some(analysis))
            if reference.analysis.is_none() && args.retarget_corpus.is_none() =>
        {
            recorded_analysis(&reference.name, analysis)
        }
        _ => None,
    };
    let artifact = match (pinned, reference.as_ref()) {
        (Some(artifact), _) => artifact,
        (None, Some(reference)) => {
            let Some(artifact) =
                crate::corpus_store::resolve(reference, config, terminal, cli.output)?
            else {
                return Ok(CommandOutcome::Cancelled);
            };
            artifact.into_path()
        }
        (None, None) if supplied.is_some() => PathBuf::from(corpus),
        (None, None) => {
            return Err(CliError::InvalidArgs(format!(
                "'{corpus}' cannot name a corpus"
            )));
        }
    };
    if let Some(required) = required {
        let found = crate::corpus_store::analysis_of(&artifact)?;
        if !found.eq_ignore_ascii_case(required) {
            let prefix = required.get(..12).unwrap_or(required);
            let elsewhere = Reference::parse(corpus)
                .filter(|reference| reference.analysis.is_none() && supplied.is_some())
                .filter(|reference| recorded_analysis(&reference.name, required).is_some())
                .map_or_else(String::new, |reference| {
                    format!(
                        ". The corpus was recorded with the question's analysis; ask that \
                         artifact with --corpus {}@{prefix}",
                        reference.name
                    )
                });
            return Err(CliError::Corpus(format!(
                "the question was asked of analysis {required}, but corpus '{corpus}' has analysis \
                 {found}; its source or analysis settings differ from when the question was saved\
                 {elsewhere}"
            )));
        }
    }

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
            lingrep_corpus::SentenceExclusions::read(
                file.path(),
                &lingrep_corpus::CorpusArtifact::open(&artifact)?,
            )
            .map_err(|error| {
                CliError::InvalidArgs(format!(
                    "{}: `exclude_sentences`: {error}",
                    args.file.display()
                ))
            })?;
            Some(file)
        }
        _ => None,
    };

    let stored_question = if args.save_match_set.is_some() {
        let name = reference
            .map(|reference| reference.name)
            .or_else(|| artifact.file_stem()?.to_str().map(str::to_owned))
            .ok_or_else(|| CliError::InvalidArgs("the saved corpus needs a UTF-8 name".into()))?;
        let mut saved = question.clone();
        saved.corpus = Some(CorpusReference {
            name,
            analysis: None,
            document,
        });
        Some(saved)
    } else {
        None
    };

    if let Some(contrast) = question.contrast {
        return contrast_answer(
            &lingrep_core::fsm::normalize_inline_pattern(&question.catalog.source),
            &artifact,
            question.scope.as_deref(),
            contrast.versus.as_deref(),
            args,
            cli,
            &color,
            config,
            terminal,
        );
    }

    let lowered = matching_command(
        args,
        &question,
        subcommand,
        &color,
        &artifact,
        exclusions.as_ref().map(tempfile::NamedTempFile::path),
        cli.output == OutputMode::Jsonl || stored_question.is_some(),
    )?;
    #[cfg(feature = "web")]
    if super::link::requested(&lowered) {
        reject_saving_link(args)?;
        return super::link::run_question(&lowered, question, Some(&artifact), terminal);
    }
    let config = lowered.execution_config()?;
    if let (Some(destination), Some(question), Command::Matches(matches)) =
        (&args.save_match_set, stored_question, &lowered.command)
    {
        return super::match_set::save(destination, question, &lowered, matches, &config, terminal);
    }
    super::dispatch(&lowered, &config, terminal)
}

#[cfg(feature = "web")]
fn reject_saving_link(args: &QuestionRunArgs) -> Result<(), CliError> {
    if args.save_match_set.is_some() {
        return Err(CliError::InvalidArgs(
            "Open the question and save its match set in separate commands.".into(),
        ));
    }
    Ok(())
}

fn matching_command(
    args: &QuestionRunArgs,
    question: &Question,
    subcommand: &str,
    color: &str,
    corpus: &Path,
    exclusions: Option<&Path>,
    json: bool,
) -> Result<Cli, CliError> {
    let source = lingrep_core::fsm::normalize_inline_pattern(&question.catalog.source);
    let mut command: Vec<OsString> = vec![
        "ling".into(),
        color.into(),
        subcommand.into(),
        "--pattern".into(),
        source.into(),
        "--corpus".into(),
        corpus.as_os_str().to_owned(),
    ];
    if let Some(clause) = question
        .scope
        .as_deref()
        .filter(|clause| !clause.trim().is_empty())
    {
        command.extend(["--where".into(), clause.into()]);
    }
    if let Some(overlaps) = question.overlaps.as_deref() {
        command.extend(["--overlaps".into(), overlaps.into()]);
    }
    if let Some(sample) = &question.sample {
        command.push(format!("--sample={:.6}", f64::from(sample.rate_per_million) / 1e6).into());
        command.push(format!("--sample-seed={}", sample.seed).into());
        if sample.blocks {
            command.push("--sample-blocks".into());
        }
    }
    if let Some(exclusions) = exclusions {
        command.extend(["--exclude-sentences".into(), exclusions.into()]);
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
    if json {
        command.push("--json".into());
    }
    command.extend(args.options.iter().map(OsString::from));
    let mut lowered = lower(command, subcommand)?;
    let (catalog, selection) = match &mut lowered.command {
        Command::Matches(args) => (&mut args.catalog, &mut args.selection),
        Command::Summarize(args) => (&mut args.catalog, &mut args.selection),
        _ => return Err(CliError::InvalidArgs("expected a matching command".into())),
    };
    catalog.question_pattern = question
        .catalog
        .pattern
        .as_ref()
        .filter(|name| !name.is_empty())
        .cloned();
    catalog.question_vectors = vector_digest(question)?;
    selection.document = question.corpus.as_ref().and_then(|corpus| corpus.document);
    Ok(lowered)
}

fn vector_digest(question: &Question) -> Result<Option<blake3::Hash>, CliError> {
    question
        .vectors_blake3
        .as_deref()
        .map(|text| {
            blake3::Hash::from_hex(text).map_err(|_| {
                CliError::InvalidArgs("`vectors_blake3` must contain 64 hexadecimal digits".into())
            })
        })
        .transpose()
}

fn recorded_analysis(name: &str, analysis: &str) -> Option<PathBuf> {
    let reference = Reference {
        name: name.to_owned(),
        analysis: Some(analysis.to_ascii_lowercase()),
    };
    recorded_artifact(&lingrep_cli_common::corpus_names::directory()?, &reference).ok()
}

/// Help headings of the options that choose how the answer is written, bounded
/// or reported. An option under any other heading is rejected after `--`.
const OUTPUT_HEADINGS: [&str; 5] = [
    "Output",
    "Diagnostics",
    "Diagrams",
    "Safety limits",
    "Execution",
];

fn reject_answer_options(subcommand: &str, options: &[String]) -> Result<(), CliError> {
    let command = Cli::command();
    let commands = [subcommand, "matches", "summarize", "contrast"]
        .into_iter()
        .filter_map(|name| command.find_subcommand(name))
        .collect::<Vec<_>>();
    let arguments = || commands.iter().flat_map(|command| command.get_arguments());
    for option in options {
        let arg = if let Some(long) = option.strip_prefix("--") {
            let long = long.split_once('=').map_or(long, |(name, _)| name);
            arguments().find(|arg| arg.get_long() == Some(long))
        } else if let Some(short) = option
            .strip_prefix('-')
            .and_then(|rest| rest.chars().next())
        {
            arguments().find(|arg| arg.get_short() == Some(short))
        } else {
            None
        };
        let Some(arg) = arg else { continue };
        let long = arg.get_long().unwrap_or_default();
        let regroups = long.starts_with("by-")
            || matches!(
                long,
                "window-position-basis" | "pattern-filter" | "group-patterns-by"
            );
        if !regroups
            && arg
                .get_help_heading()
                .is_none_or(|heading| OUTPUT_HEADINGS.contains(&heading))
        {
            continue;
        }
        let field = match long {
            "where" => Some("where"),
            "versus" => Some("contrast.versus"),
            "overlaps" => Some("overlaps"),
            "sample" | "sample-seed" | "sample-blocks" => Some("sample"),
            "exclude-sentences" => Some("exclude_sentences"),
            "pattern" | "patterns" => Some("catalog.source"),
            _ if long.starts_with("by-") => Some("group_by"),
            _ => None,
        };
        let remedy = match (long, field) {
            ("corpus", _) => "give `--corpus` before `--`".to_owned(),
            (_, Some(field)) => format!("edit the question's `{field}` instead"),
            (_, None) => "a question has no field for it".to_owned(),
        };
        return Err(CliError::InvalidArgs(format!(
            "`--{long}` after `--` would change the answer, which the question file defines; \
             {remedy}"
        )));
    }
    Ok(())
}

fn lower(command: Vec<OsString>, subcommand: &str) -> Result<Cli, CliError> {
    let mut lowered = Cli::try_parse_from(command).map_err(|error| {
        let rendered = error.to_string();
        let message = rendered.lines().next().unwrap_or_default();
        CliError::InvalidArgs(format!(
            "{} in the options after `--` of `ling question run`; `ling {subcommand} --help` \
             lists them",
            message.strip_prefix("error: ").unwrap_or(message)
        ))
    })?;
    whole_catalog(&mut lowered);
    Ok(lowered)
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

#[allow(clippy::too_many_arguments)]
fn contrast_answer(
    source: &str,
    artifact: &Path,
    scope: Option<&str>,
    versus: Option<&str>,
    args: &QuestionRunArgs,
    cli: &Cli,
    color: &str,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
) -> Result<CommandOutcome, CliError> {
    crate::catalog_input::load_and_compile(&crate::catalog_input::CatalogInput::Catalog(
        source.to_owned(),
    ))?;
    let directory = tempfile::tempdir().map_err(CliError::Io)?;
    let table = directory.path().join("question.lingtable");
    let mut command: Vec<OsString> = vec![
        "ling".into(),
        color.into(),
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
    let lowered = lower(command, "contrast")?;
    let Command::Contrast(contrast) = &lowered.command else {
        return Err(CliError::InvalidArgs(
            "the options after `--` select a command other than `contrast`".to_owned(),
        ));
    };

    let artifact = std::path::absolute(artifact).map_err(CliError::Io)?;
    std::fs::write(directory.path().join("inline.lx"), source).map_err(CliError::Io)?;
    let mut step = std::process::Command::new(std::env::current_exe().map_err(CliError::Io)?);
    step.current_dir(directory.path())
        .arg(color)
        .args([
            "summarize",
            "--write-table",
            "question.lingtable",
            "--patterns",
            "inline.lx",
            "--corpus",
        ])
        .arg(&artifact);
    if lowered.output == OutputMode::Jsonl {
        step.arg("--json");
    }
    let status = step
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(CliError::Io)?;
    if !status.success() {
        return Ok(if terminal.cancellation().is_cancelled() {
            CommandOutcome::Cancelled
        } else if status.code() == Some(2) {
            CommandOutcome::Rejected
        } else {
            CommandOutcome::Failure
        });
    }
    super::contrast::answer(contrast, String::new(), config, terminal, lowered.output)
}
