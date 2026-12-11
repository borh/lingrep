use std::ffi::OsString;
use std::io::Write;
use std::path::Path;

use lingrep_cli_common::protocol::question::{CorpusReference, Question};

use crate::catalog_input::load_and_compile_with_vectors;
use crate::cli::{
    AnalyzerArg, Cli, Command, ProfileArg, QueryInputArgs, ResourceArgs, SegmentationArg,
};
use crate::error::CliError;
use crate::terminal::TerminalArbiter;

use super::CommandOutcome;
use super::query_scope::parse_scope;

enum Target<'a> {
    Link {
        name: &'a str,
        base: &'a str,
    },
    Serve {
        address: &'a str,
        input: &'a QueryInputArgs,
        resources: &'a ResourceArgs,
    },
}

struct Request<'a> {
    target: Result<Target<'a>, CliError>,
    catalog: &'a crate::cli::CatalogArgs,
    clause: Option<&'a str>,
    overlaps: crate::cli::OverlapsArg,
    vectors: Option<&'a std::path::Path>,
    no_compounds: bool,
}

fn request(cli: &Cli) -> Option<Request<'_>> {
    let (link, serve, input, resources, catalog, selection, overlaps, vectors, no_compounds) =
        match &cli.command {
            Command::Matches(args) => (
                &args.link,
                &args.serve,
                &args.input,
                &args.resources,
                &args.catalog,
                &args.selection,
                args.overlaps,
                &args.vectors,
                args.no_compounds,
            ),
            Command::Summarize(args) => (
                &args.link,
                &args.serve,
                &args.input,
                &args.resources,
                &args.catalog,
                &args.selection,
                args.overlaps,
                &args.vectors,
                args.no_compounds,
            ),
            _ => return None,
        };
    let target = match (link.as_deref(), serve.as_deref()) {
        (Some(link), _) => link
            .split_once('=')
            .filter(|(name, base)| !name.is_empty() && !base.is_empty())
            .map(|(name, base)| Target::Link { name, base })
            .ok_or_else(|| {
                CliError::InvalidArgs(
                    "--link takes NAME=URL, such as science=http://127.0.0.1:3000/".into(),
                )
            }),
        (None, Some(address)) => Ok(Target::Serve {
            address,
            input,
            resources,
        }),
        (None, None) => return None,
    };
    Some(Request {
        target,
        catalog,
        clause: selection.clause.as_deref(),
        overlaps,
        vectors: vectors.as_deref(),
        no_compounds,
    })
}

pub fn requested(cli: &Cli) -> bool {
    request(cli).is_some()
}

pub fn remote_requested(cli: &Cli) -> bool {
    match &cli.command {
        Command::Matches(args) => args.link.is_some(),
        Command::Summarize(args) => args.link.is_some(),
        _ => false,
    }
}

pub fn run(cli: &Cli, terminal: &TerminalArbiter) -> Result<CommandOutcome, CliError> {
    let request = request(cli).expect("dispatch checked `requested`");
    let target = request.target?;
    let name = target.corpus_name();
    let catalog = load_and_compile_with_vectors(
        &request.catalog.catalog_input()?,
        request.vectors,
        request.overlaps.into(),
    )?;
    parse_scope(request.clause)?;
    let query = lingrep_web::permalink::workbench_link(
        &catalog.source.text,
        name,
        request.clause,
        request.overlaps.into(),
        !request.no_compounds,
    )
    .and_then(|query| {
        lingrep_web::permalink::pin_vectors(query, catalog.vectors.as_ref().map(|v| v.blake3))
    })
    .map_err(|error| {
        CliError::InvalidArgs(match error {
            lingrep_web::permalink::PermalinkError::TooLarge => {
                "the catalog and clause are too large for a link".into()
            }
            lingrep_web::permalink::PermalinkError::Malformed => {
                format!("--link: `{name}` is not a corpus name")
            }
        })
    })?;
    target.open(&query, &catalog.source.text, request.vectors, terminal)
}

pub fn run_question(
    cli: &Cli,
    mut question: Question,
    artifact: Option<&Path>,
    terminal: &TerminalArbiter,
) -> Result<CommandOutcome, CliError> {
    let Command::Matches(matches) = &cli.command else {
        return Err(CliError::InvalidArgs(
            "Search links require a matching question. Open the question without grouping or --summarize.".into(),
        ));
    };
    if question.sample.is_some() || question.exclude_sentences.is_some() {
        return Err(CliError::InvalidArgs(
            "Search links require a question without sampling or sentence exclusions.".into(),
        ));
    }
    if matches
        .limit
        .and_then(crate::presentation::ExplicitLimit::resolve)
        .is_some()
        || matches.retain.is_some()
    {
        return Err(CliError::InvalidArgs(
            "Search links run the full question. Drop --retain and omit --limit or use --limit all.".into(),
        ));
    }
    let request = request(cli).expect("dispatch checked `requested`");
    let target = request.target?;
    let name = target.corpus_name();
    lingrep_web::corpus_set::CorpusName::parse(name)
        .map_err(|error| CliError::InvalidArgs(error.to_string()))?;
    parse_scope(request.clause)?;
    let analysis = if let Some(artifact) = artifact {
        crate::corpus_store::analysis_of(artifact)?
    } else {
        question
            .corpus
            .as_ref()
            .and_then(|corpus| corpus.analysis.as_deref())
            .and_then(|analysis| blake3::Hash::from_hex(analysis).ok())
            .ok_or_else(|| {
                CliError::InvalidArgs(
                    "The saved question must record a 64-digit hexadecimal corpus analysis.".into(),
                )
            })?
            .to_hex()
            .to_string()
    };
    let recorded_vectors = request.catalog.question_vectors;
    let binds_local_vectors = artifact.is_some()
        && (!matches!(target, Target::Link { .. }) || recorded_vectors.is_none());
    if binds_local_vectors {
        let catalog = load_and_compile_with_vectors(
            &request.catalog.catalog_input()?,
            request.vectors,
            request.overlaps.into(),
        )?;
        question.catalog.source = catalog.source.text;
        if let Some(table) = catalog.vectors.as_ref() {
            question.vectors_blake3 = Some(table.blake3.to_hex().to_string());
        }
    } else {
        question.catalog.source = question.catalog.normalized_source();
        crate::catalog_input::question_uses_vectors(
            &question.catalog.source,
            request.catalog.question_pattern.as_deref(),
            request.overlaps.into(),
        )?;
        question.vectors_blake3 = recorded_vectors.map(|digest| digest.to_hex().to_string());
    }
    if matches.overlaps == crate::cli::OverlapsArg::Catalog {
        question.overlaps = None;
    }
    question
        .catalog
        .pattern
        .clone_from(&request.catalog.question_pattern);
    question.corpus = Some(CorpusReference {
        name: name.to_owned(),
        analysis: Some(analysis),
        document: matches.selection.document,
    });
    question.presentation = None;
    let fragment = lingrep_web::permalink::question_fragment(&question).map_err(|error| {
        use lingrep_web::permalink::PermalinkError;
        CliError::InvalidArgs(match error {
            PermalinkError::TooLarge => {
                "The question is too large for a link. Open its file in Search.".into()
            }
            PermalinkError::Malformed => "could not encode the question link".into(),
        })
    })?;
    target.open(
        &fragment,
        &question.catalog.source,
        request.vectors,
        terminal,
    )
}

impl<'a> Target<'a> {
    fn corpus_name(&self) -> &'a str {
        match self {
            Self::Link { name, .. } => name,
            Self::Serve { .. } => lingrep_web::corpus_set::CorpusName::DEFAULT,
        }
    }

    fn open(
        self,
        location: &str,
        source: &str,
        vectors: Option<&Path>,
        terminal: &TerminalArbiter,
    ) -> Result<CommandOutcome, CliError> {
        match self {
            Self::Link { base, .. } => {
                let base = base.split(['?', '#']).next().unwrap_or(base);
                let separator = if base.ends_with('/') { "" } else { "/" };
                writeln!(std::io::stdout(), "{base}{separator}{location}").map_err(CliError::Io)?;
            }
            Self::Serve {
                address,
                input,
                resources,
            } => {
                lingrep_web::serve::run_until_opening(
                    &server_args(address, input, resources, vectors)?,
                    terminal.signal_count(),
                    location,
                    source,
                )
                .map_err(CliError::from)?;
            }
        }
        Ok(CommandOutcome::Success)
    }
}

fn server_args(
    address: &str,
    input: &QueryInputArgs,
    resources: &ResourceArgs,
    vectors: Option<&std::path::Path>,
) -> Result<lingrep_web::Args, CliError> {
    if resources.analyzer != AnalyzerArg::Vibrato
        || resources.analyzer_config.is_some()
        || resources.profile != ProfileArg::Morphology
        || resources.segmentation != SegmentationArg::Input
        || resources.normalization() != lingrep_core::analysis::NormalizationPolicy::None
        || resources.sudachi_dict.is_some()
        || resources.sudachi_resources.is_some()
        || resources.sudachi_split.is_some()
        || resources.sudachi_edition.is_some()
    {
        return Err(CliError::InvalidArgs(
            "--serve supports only Vibrato morphology with input segmentation and no normalization; use ling corpus build with the desired analyzer settings, then --corpus ARTIFACT --serve".into(),
        ));
    }
    let (host, port) = address
        .rsplit_once(':')
        .filter(|(host, port)| !host.is_empty() && !port.is_empty())
        .ok_or_else(|| {
            CliError::InvalidArgs("--serve takes HOST:PORT, such as --serve=127.0.0.1:3000".into())
        })?;
    let corpus = input
        .corpus
        .as_ref()
        .or(input.root.as_ref())
        .filter(|path| path.as_os_str() != "-")
        .ok_or_else(|| {
            CliError::InvalidArgs(
                "--serve requires a corpus file or directory; stdin is not supported".into(),
            )
        })?;
    let arguments: [OsString; 7] = [
        "ling serve".into(),
        "--host".into(),
        host.into(),
        "--port".into(),
        port.into(),
        "--input".into(),
        corpus.into(),
    ];
    let mut args = <lingrep_web::Args as clap::Parser>::try_parse_from(arguments)
        .map_err(|error| CliError::InvalidArgs(error.to_string()))?;
    args.dict.dict_path.clone_from(&input.dict_path);
    args.input.input_format = input.input_format;
    args.markdown = input.markdown.clone();
    if let Some(vectors) = vectors {
        args.vectors = Some(vectors.to_owned());
    }
    Ok(args)
}
