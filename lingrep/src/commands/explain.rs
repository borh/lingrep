use std::io::{self, Write};
use std::path::Path;

use crate::analyzer_selection::InputAnalyzer;
use crate::catalog_input::load_and_compile;
use crate::cli::{CacheArgs, Cli, Command, CorpusCommand, ExecutionCliConfig, QueryInputArgs};
use crate::corpus_mode::{Preflight, ResolvedCorpus, preflight};
use crate::error::CliError;
use crate::presentation::{ExplicitLimit, OutputMode};
use crate::protocol::invocation::{InvocationData, InvocationEnvelope};
use crate::protocol::write_jsonl;
use lingrep_cli_common::SafeText;

use super::CommandOutcome;

pub fn requested(cli: &Cli) -> bool {
    match &cli.command {
        Command::Matches(args) => args.plan,
        Command::Summarize(args) => args.plan,
        Command::Tokenize(args) => args.plan,
        Command::Attributes(args) => args.plan,
        Command::Corpus(args) => match &args.command {
            CorpusCommand::Build(args) => args.plan,
            CorpusCommand::Inspect(args) => args.plan,
            CorpusCommand::Sources(args) => args.plan,
            CorpusCommand::Variants(args) => args.plan,
            CorpusCommand::List
            | CorpusCommand::History(_)
            | CorpusCommand::Render(_)
            | CorpusCommand::Disk(_)
            | CorpusCommand::Name(_)
            | CorpusCommand::Prune(_) => false,
        },
        Command::Doctor(_)
        | Command::SelfManage(_)
        | Command::Dictionary(_)
        | Command::Neighbors(_)
        | Command::Diff(_)
        | Command::Analyzer(_)
        | Command::Check(_)
        | Command::Fmt(_)
        | Command::Table(_)
        | Command::Contrast(_)
        | Command::Mine(_)
        | Command::MineSignificance(_)
        | Command::Question(_)
        | Command::Report(_)
        | Command::Explore(_)
        | Command::Describe(_)
        | Command::Completions(_)
        | Command::Manpages(_)
        | Command::Schema(_) => false,
        #[cfg(feature = "web")]
        Command::Serve(_) => false,
    }
}

pub fn run(cli: &Cli, config: &ExecutionCliConfig) -> Result<CommandOutcome, CliError> {
    let plan = resolve(cli, config)?;
    let (catalog_source, catalog_fingerprint) = resolve_catalog(cli)?;
    let data = InvocationData {
        command: plan.command.into(),
        catalog_source,
        catalog_fingerprint,
        dictionary_path: plan.dictionary_path,
        dictionary_source: plan.dictionary_source.map(str::to_owned),
        input_kind: plan.input_kind.into(),
        output_mode: match (&cli.command, cli.output) {
            (Command::Tokenize(args), _) if args.output_format.is_some() => "conllu",
            (_, OutputMode::Human) => "human",
            (_, OutputMode::Jsonl) => "json",
            (_, OutputMode::Tsv) => "tsv",
        }
        .into(),
        color: format!("{:?}", cli.color).to_lowercase(),
        progress: progress(cli),
        limits: plan.limits,
        schemas: schemas(cli),
    };
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    match cli.output {
        OutputMode::Jsonl => {
            write_jsonl(&mut writer, &InvocationEnvelope::new(data)).map_err(CliError::from)?
        }
        OutputMode::Human | OutputMode::Tsv => {
            writeln!(writer, "command: {}", data.command).map_err(CliError::stdout)?;
            writeln!(writer, "input: {}", data.input_kind).map_err(CliError::stdout)?;
            if let Some(source) = &data.catalog_source {
                writeln!(writer, "patterns: {}", SafeText::from_untrusted(source))
                    .map_err(CliError::stdout)?;
            }
            if let Some(dictionary) = &data.dictionary_path {
                writeln!(
                    writer,
                    "dictionary: {}",
                    SafeText::from_untrusted(dictionary)
                )
                .map_err(CliError::stdout)?;
            }
            writeln!(writer, "output: {}", data.output_mode).map_err(CliError::stdout)?;
            writeln!(writer, "settings:").map_err(CliError::stdout)?;
            if let Some(settings) = data.limits.as_object() {
                for (name, value) in settings.iter().filter(|(_, value)| !value.is_null()) {
                    writeln!(writer, "  {}: {value}", name.replace('_', " "))
                        .map_err(CliError::stdout)?;
                }
            }
        }
    }
    Ok(CommandOutcome::Success)
}

#[derive(Default)]
struct Plan {
    command: &'static str,
    input_kind: &'static str,
    limits: serde_json::Value,
    dictionary_path: Option<String>,
    dictionary_source: Option<&'static str>,
}

impl Plan {
    fn select_analyzer(&mut self, analyzer: InputAnalyzer<'_>) -> Result<(), CliError> {
        for path in analyzer.resource_paths() {
            stat(path)?;
        }
        if let Some((path, source)) = analyzer.dictionary() {
            self.dictionary_path = Some(path.display().to_string());
            self.dictionary_source = Some(source);
        }
        Ok(())
    }
}

fn resolve(cli: &Cli, config: &ExecutionCliConfig) -> Result<Plan, CliError> {
    match &cli.command {
        Command::Matches(args) => query(
            "matches",
            &args.input,
            config,
            args.context,
            args.limit.as_ref().map(|v| v.resolve()),
            &args.cache,
        ),
        Command::Summarize(args) => query(
            "summarize",
            &args.input,
            config,
            None,
            args.top.as_ref().map(|v| v.resolve()),
            &args.cache,
        ),
        Command::Tokenize(args) => query(
            "tokenize",
            &args.input,
            config,
            None,
            args.limit.as_ref().map(|v| v.resolve()),
            &args.cache,
        ),
        Command::Attributes(args) => {
            query("coverage", &args.input, config, None, None, &args.cache)
        }
        Command::Corpus(args) => match &args.command {
            CorpusCommand::Build(args) => {
                let (_, format) =
                    super::corpus::validate_build_root(&args.root, args.input_format, config)?;
                let mut plan = Plan {
                    command: "corpus build",
                    input_kind: "direct",
                    limits: serde_json::json!({
                        "workers": config.workers,
                        "adapter_workers": config.adapter_workers,
                    }),
                    ..Plan::default()
                };
                plan.select_analyzer(InputAnalyzer::select(
                    format,
                    config,
                    args.dict_path.as_deref(),
                )?)?;
                Ok(plan)
            }
            CorpusCommand::Inspect(args) => {
                read_manifest(&super::corpus::inspect_path(&args.artifact)?)?;
                Ok(Plan {
                    command: "corpus inspect",
                    input_kind: "prepared",
                    limits: serde_json::json!({
                        "verify": args.verify,
                        "documents": args.documents,
                        "metadata": args.metadata,
                        "annotations": args.annotations,
                        "after_span_kind": args.after_span_kind,
                    }),
                    ..Plan::default()
                })
            }
            CorpusCommand::Sources(args) => {
                stat(&args.root)?;
                Ok(Plan {
                    command: "corpus inventory",
                    input_kind: "direct",
                    limits: serde_json::json!({"max_documents": args.traversal.max_documents}),
                    ..Plan::default()
                })
            }
            CorpusCommand::Variants(args) => {
                stat(&args.target)?;
                Ok(Plan {
                    command: "corpus variants",
                    input_kind: "prepared",
                    limits: serde_json::json!({
                        "limit": args.limit.and_then(ExplicitLimit::resolve),
                        "prune": args.prune,
                    }),
                    ..Plan::default()
                })
            }
            CorpusCommand::List
            | CorpusCommand::History(_)
            | CorpusCommand::Render(_)
            | CorpusCommand::Disk(_)
            | CorpusCommand::Name(_)
            | CorpusCommand::Prune(_) => Err(CliError::InvalidArgs(
                "--plan is not supported by this command".into(),
            )),
        },
        _ => Err(CliError::InvalidArgs(
            "--plan is not supported by this command".into(),
        )),
    }
}

fn query(
    command: &'static str,
    input: &QueryInputArgs,
    config: &ExecutionCliConfig,
    context: Option<usize>,
    limit: Option<Option<u64>>,
    cache: &CacheArgs,
) -> Result<Plan, CliError> {
    let mut analyzer_config = std::borrow::Cow::Borrowed(config);
    let mut dict_path = input.dict_path.clone();
    let (input_kind, format) = match preflight(input, cache)? {
        Preflight::Decided(ResolvedCorpus {
            corpus: Some(artifact),
            ..
        }) => {
            read_manifest(&artifact)?;
            ("prepared", None)
        }
        Preflight::Decided(_) => {
            let root = input
                .root
                .as_deref()
                .ok_or_else(|| CliError::InvalidArgs("ROOT or --corpus is required".into()))?;
            let stdin = root == Path::new("-");
            if !stdin {
                stat(root)?;
            }
            let format = input.direct_format();
            crate::cli::validate_format_root(format, Some(root), stdin)
                .map_err(CliError::InvalidArgs)?;
            (if stdin { "stdin" } else { "direct" }, Some(format))
        }
        Preflight::Search(root) => {
            let (_, format) =
                super::corpus::validate_build_root(&root, input.input_format, config)?;
            ("cached", Some(format))
        }
        Preflight::Named(reference) => match crate::corpus_store::decide(&reference)? {
            crate::corpus_store::Decision::Recorded(_) => ("prepared", None),
            crate::corpus_store::Decision::Build(definition) => {
                let request = definition.build_request()?;
                analyzer_config = std::borrow::Cow::Owned(definition.config(config)?);
                dict_path = request.dict_path;
                let (_, format) = super::corpus::validate_build_root(
                    &request.root,
                    request.input_format,
                    &analyzer_config,
                )?;
                ("cached", Some(format))
            }
        },
    };
    let mut plan = Plan {
        command,
        input_kind,
        limits: serde_json::json!({
            "workers": config.workers,
            "context": context,
            "limit": limit.flatten(),
            "batch_sentences": config.limits.max_stage_sentences,
            "batch_raw_bytes": config.limits.max_stage_input_bytes,
            "max_record_bytes": config.limits.max_input_record_bytes,
            "max_tokenized_bytes": config.limits.max_tokenized_bytes,
        }),
        ..Plan::default()
    };
    if let Some(format) = format {
        plan.select_analyzer(InputAnalyzer::select(
            format,
            &analyzer_config,
            dict_path.as_deref(),
        )?)?;
    } else {
        plan.dictionary_source = Some("prepared");
    }
    Ok(plan)
}

fn resolve_catalog(cli: &Cli) -> Result<(Option<String>, Option<String>), CliError> {
    // Optional catalog: `None` only when neither spelling was given. Falling
    // through to the catch-all below would report no provenance for a run that
    // compiles a catalog and reports exclusions from it.
    if let Command::Attributes(args) = &cli.command {
        return match args.catalog.catalog_input() {
            None => Ok((None, None)),
            Some(input) => {
                let catalog = load_and_compile(&input)?;
                Ok((Some(catalog.source.name), Some(catalog.fingerprint)))
            }
        };
    }
    let catalog = match &cli.command {
        Command::Matches(args) => Some(&args.catalog),
        Command::Summarize(args) => Some(&args.catalog),
        Command::Tokenize(_) | Command::Corpus(_) => None,
        _ => None,
    };
    let Some(catalog) = catalog else {
        return Ok((None, None));
    };
    let catalog = load_and_compile(&catalog.catalog_input()?)?;
    Ok((Some(catalog.source.name), Some(catalog.fingerprint)))
}

fn schemas(cli: &Cli) -> Vec<String> {
    if cli.output != OutputMode::Jsonl {
        return Vec::new();
    }
    let schema = match &cli.command {
        Command::Summarize(args) if args.by_window.is_some() => {
            crate::protocol::window_counts::SCHEMA
        }
        Command::Matches(_) | Command::Summarize(_) => "lingrep.query/v2",
        Command::Tokenize(_) => "lingrep.tokenize/v1",
        Command::Attributes(_) => "lingrep.attributes/v1",
        Command::Corpus(_) => "lingrep.sources/v1",
        _ => return Vec::new(),
    };
    vec![schema.into(), "lingrep.diagnostic/v1".into()]
}

fn stat(path: &Path) -> Result<(), CliError> {
    std::fs::metadata(path)
        .map(|_| ())
        .map_err(|source| CliError::InputIo {
            path: path.to_path_buf(),
            source,
        })
}

fn read_manifest(artifact: &Path) -> Result<(), CliError> {
    let path = artifact.join("manifest.json");
    let bytes = std::fs::read(&path).map_err(|source| CliError::InputIo {
        path: path.clone(),
        source,
    })?;
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .map(|_| ())
        .map_err(|error| CliError::Parse(format!("{}: {error}", path.display())))
}

fn progress(cli: &Cli) -> String {
    let value = match &cli.command {
        Command::Matches(args) => args.resources.progress,
        Command::Summarize(args) => args.resources.progress,
        Command::Tokenize(args) => args.resources.progress,
        Command::Attributes(args) => args.resources.progress,
        Command::Corpus(args) => match &args.command {
            CorpusCommand::Build(args) => args.resources.progress,
            CorpusCommand::Sources(args) => args.progress,
            CorpusCommand::List
            | CorpusCommand::History(_)
            | CorpusCommand::Inspect(_)
            | CorpusCommand::Variants(_)
            | CorpusCommand::Render(_)
            | CorpusCommand::Disk(_)
            | CorpusCommand::Name(_)
            | CorpusCommand::Prune(_) => crate::presentation::ProgressMode::Never,
        },
        _ => crate::presentation::ProgressMode::Never,
    };
    format!("{value:?}").to_lowercase()
}
