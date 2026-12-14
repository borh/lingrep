//! Command dispatch boundaries.

mod analyzer;
mod analyzer_packages;
pub(crate) mod attributes;
pub mod check;
mod check_diagram;
pub mod completions;
mod conllu_export;
pub mod contrast;
pub mod corpus;
mod corpus_history;
mod corpus_metadata;
pub mod describe;
pub mod dictionary;
pub mod diff;
pub mod disk;
pub mod doctor;
mod ending_report;
pub mod explain;
pub mod explore;
mod fmt;
#[cfg(feature = "web")]
mod link;
pub mod manpages;
mod match_set;
pub mod matches;
mod mine;
pub mod neighbors;
pub mod prune;
pub(crate) mod query_completion;
pub(crate) mod query_resolution;
pub(crate) mod query_scope;
pub(crate) mod query_source;
pub(crate) mod query_support;
mod question;
mod report;
pub mod schema;
pub mod summarize;
pub mod table;
pub mod tokenize;
mod tokenize_reading;
pub mod variants;
mod window_counts;

use crate::cli::{
    AnalyzerCommand, Cli, Command, CorpusCommand, DictionaryCommand, ExecutionCliConfig,
};
use crate::error::CliError;
use crate::terminal::TerminalArbiter;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    Success,
    Failure,
    /// A step run as a child process rejected its input and reported the
    /// error; the command exits as a usage error does, without a diagnostic
    /// of its own.
    Rejected,
    Cancelled,
    DisplayClosed,
}

/// Replaces each `--corpus NAME` of the commands that read an artifact
/// directly, or hand it to the server, with the artifact the name resolves
/// to. `doctor` takes the recorded artifact and builds nothing. Returns
/// `false` when preparing one was cancelled.
pub fn resolve_named_corpora(
    cli: &mut Cli,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
) -> Result<bool, CliError> {
    let output = cli.output;
    let reference = |path: &std::path::Path| {
        path.to_str()
            .and_then(crate::corpus_store::Reference::parse)
    };
    #[cfg(feature = "web")]
    let serving = |link: &Option<String>, serve: &Option<String>, plan: bool| {
        link.is_none() && serve.is_some() && !plan
    };
    let paths: Vec<&mut std::path::PathBuf> = match &mut cli.command {
        Command::Table(args) => vec![&mut args.corpus],
        Command::Contrast(args) => vec![&mut args.corpus],
        Command::Mine(args) => args.corpus.iter_mut().collect(),
        Command::Explore(args) => args.query.input.corpus.iter_mut().collect(),
        #[cfg(feature = "web")]
        Command::Matches(args) if serving(&args.link, &args.serve, args.plan) => {
            args.input.corpus.iter_mut().collect()
        }
        #[cfg(feature = "web")]
        Command::Summarize(args) if serving(&args.link, &args.serve, args.plan) => {
            args.input.corpus.iter_mut().collect()
        }
        Command::Doctor(args) => {
            if let Some(path) = &mut args.corpus
                && let Some(reference) = reference(path)
            {
                *path = crate::corpus_store::recorded(&reference)?;
            }
            Vec::new()
        }
        _ => Vec::new(),
    };
    for path in paths {
        let Some(reference) = reference(path) else {
            continue;
        };
        match crate::corpus_store::resolve(&reference, config, terminal, output)? {
            Some(artifact) => *path = artifact.into_path(),
            None => return Ok(false),
        }
    }
    Ok(true)
}

pub fn dispatch(
    cli: &Cli,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
) -> Result<CommandOutcome, CliError> {
    let output = cli.output;
    if explain::requested(cli) {
        return explain::run(cli, config);
    }
    #[cfg(feature = "web")]
    if link::requested(cli) {
        return link::run(cli, terminal);
    }
    match &cli.command {
        Command::Analyzer(args) => match &args.command {
            AnalyzerCommand::Packages(args) => analyzer_packages::run(args, output),
            AnalyzerCommand::Prepare(args) => analyzer::run(args, config, output),
        },
        Command::SelfManage(crate::cli::SelfCommand::Upgrade { check }) => {
            if output != crate::presentation::OutputMode::Human {
                return Err(CliError::UnsupportedOutput {
                    command: "self upgrade",
                    output: if output == crate::presentation::OutputMode::Jsonl {
                        "json"
                    } else {
                        "tsv"
                    },
                });
            }
            let status = std::process::Command::new("sh")
                .args([
                    "-c",
                    include_str!("../../../scripts/install.sh"),
                    "ling",
                    "--self-upgrade",
                ])
                .arg(std::env::current_exe()?)
                .args([
                    env!("CARGO_PKG_VERSION"),
                    if *check { "check" } else { "apply" },
                ])
                .status()?;
            Ok(if status.success() {
                CommandOutcome::Success
            } else {
                CommandOutcome::Failure
            })
        }
        Command::Doctor(args) => doctor::run(args, config, terminal, output),
        Command::Dictionary(args) => match &args.command {
            DictionaryCommand::List => dictionary::run_list(output),
            DictionaryCommand::Inspect(args) => dictionary::run_inspect(args, output),
            DictionaryCommand::Search(args) => dictionary::run_search(args, terminal, output),
            DictionaryCommand::Candidates(args) => {
                dictionary::run_candidates(args, terminal, output)
            }
            DictionaryCommand::Install(args) => dictionary::run_install(args, output),
        },
        Command::Neighbors(args) => neighbors::run(args, output),
        Command::Diff(args) => diff::run(args, output),
        Command::Check(args)
            if args.diagram && output == crate::presentation::OutputMode::Jsonl =>
        {
            Err(CliError::UnsupportedOutput {
                command: "check --diagram",
                output: "json",
            })
        }
        Command::Check(args) => check::run(args, config, terminal, output),
        Command::Fmt(args) => fmt::run(args, output),
        Command::Matches(args) => matches::run(args, config, terminal, output, cli.color),
        Command::Summarize(args) => summarize::run(args, config, terminal, output),
        Command::Table(args) => table::run(args, config, terminal, output),
        Command::Contrast(args) => contrast::run(args, config, terminal, output),
        Command::Mine(args) => mine::run(args, terminal, output),
        Command::Question(args) => match &args.command {
            crate::cli::QuestionCommand::Init(args) => question::init(args, output),
            crate::cli::QuestionCommand::Run(args) => question::run(args, cli, config, terminal),
        },
        Command::Report(args) => match &args.command {
            crate::cli::ReportCommand::Render(args) => report::run(args, terminal, output),
            crate::cli::ReportCommand::Build(args) => report::build(args, terminal, output),
        },
        Command::MineSignificance(args) => mine::significance(args, terminal, output),
        Command::Corpus(args) => match &args.command {
            CorpusCommand::List => corpus::run_list(output),
            CorpusCommand::History(args) => corpus_history::run(args, terminal, output),
            CorpusCommand::Sources(args) => corpus::run_sources(args, config, terminal, output),
            CorpusCommand::Build(args) => corpus::run_build(args, config, terminal, output),
            CorpusCommand::Inspect(args) => corpus::run_inspect(args, config, terminal, output),
            CorpusCommand::Variants(args) => variants::run(args, output),
            CorpusCommand::Disk(args) => disk::run(args, config, terminal, output),
            CorpusCommand::Prune(args) => prune::run(args, config, terminal, output),
            CorpusCommand::Name(args) => corpus::run_name(args),
            CorpusCommand::Render(_) if output == crate::presentation::OutputMode::Jsonl => {
                Err(CliError::UnsupportedOutput {
                    command: "corpus render",
                    output: "json",
                })
            }
            CorpusCommand::Render(args) => corpus::run_render(args, config, terminal),
        },
        Command::Tokenize(args) => tokenize::run(args, config, terminal, output),
        Command::Attributes(args) => attributes::run(args, config, terminal, output),
        Command::Explore(_) if output == crate::presentation::OutputMode::Jsonl => {
            Err(CliError::UnsupportedOutput {
                command: "explore",
                output: "json",
            })
        }
        Command::Explore(args) => explore::run(args, config, terminal),
        #[cfg(feature = "web")]
        Command::Serve(_) if output == crate::presentation::OutputMode::Jsonl => {
            Err(CliError::UnsupportedOutput {
                command: "serve",
                output: "json",
            })
        }
        #[cfg(feature = "web")]
        Command::Serve(args) => lingrep_web::serve::run_until(args, terminal.signal_count())
            .map(|()| CommandOutcome::Success)
            .map_err(CliError::from),
        Command::Describe(args) => describe::run(args, output),
        Command::Completions(args) => completions::run(args, output),
        Command::Manpages(args) => manpages::run(args, output),
        Command::Schema(args) => schema::run(args, output),
    }
}
