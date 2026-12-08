//! Which corpus a query reads: ROOT directly, or a prepared artifact.
//!
//! Filesystem queries analyze ROOT directly by default. `--cache` explicitly
//! requests reuse of a compatible prepared artifact beside ROOT, or creation
//! when none exists. Stdin has no reopenable name and cannot be cached.
//!
//! Resolution happens before query execution. For `--cache`, it observes ROOT
//! in full to derive the exact source identity, then states the same build
//! request `corpus build` states. The two agree on which artifact answers to a
//! source by construction rather than by convention.

use std::io::Write;
use std::path::{Path, PathBuf};

use lingrep_cli_common::MarkdownReaderArgs;

use crate::cli::{CacheArgs, ExecutionCliConfig, QueryInputArgs};
use crate::commands::corpus::{BuildRequest, EnsuredArtifact, PublicationRole, ensure_artifact};
use crate::error::CliError;
use crate::output::sanitize_terminal;
use crate::presentation::{OutputMode, ProgressMode};
use crate::terminal::TerminalArbiter;

/// Which corpus the run will read, and how that was decided.
#[derive(Debug)]
pub struct ResolvedCorpus {
    /// The artifact to read, or `None` to analyze ROOT directly.
    pub corpus: Option<PathBuf>,
    /// How the corpus was chosen.
    ///
    /// *Which* corpus answered is already in the run record: `RunCorpus`
    /// distinguishes `prepared` — with the artifact's own source and analysis
    /// identity — from `direct`, and everything a consumer must treat
    /// differently between the two paths follows from that distinction rather
    /// than from this one. So this is reported to a person, not to the
    /// protocol, and no contract moves.
    pub origin: CorpusOrigin,
    _temporary: Option<tempfile::TempDir>,
}

/// How a run's corpus was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CorpusOrigin {
    /// The caller named an artifact with `--corpus`.
    Addressed,
    /// A matching artifact was found beside ROOT and reused.
    Reused,
    /// No artifact matched, so `--cache` built one.
    Prepared,
    /// ROOT is analyzed directly because caching was not requested.
    Direct,
    Temporary,
}

/// Decides which corpus a query reads, before any reading begins.
///
/// `markdown` is the query's own section policy: it decides which lines become
/// sentences at all, so it is part of what the artifact *is* and reaches the
/// identity this resolution matches against.
pub fn resolve(
    input: &QueryInputArgs,
    cache: &CacheArgs,
    markdown: &MarkdownReaderArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<ResolvedCorpus, CliError> {
    let resolved = decide(input, cache, markdown, config, terminal, output)?;
    // A human-format run that creates an artifact prints its path in every
    // `--progress` mode.
    if let (Some(path), CorpusOrigin::Prepared, OutputMode::Human) =
        (&resolved.corpus, resolved.origin, output)
    {
        config
            .stderr
            .diagnostic(|stderr| {
                writeln!(
                    stderr,
                    "prepared corpus: {}",
                    sanitize_terminal(&path.display().to_string())
                )
            })
            .map_err(CliError::Io)?;
    } else if config.progress == ProgressMode::Always {
        let _ = config
            .stderr
            .diagnostic(|stderr| match (&resolved.corpus, resolved.origin) {
                (Some(path), CorpusOrigin::Reused) => writeln!(
                    stderr,
                    "corpus: reusing the prepared artifact at {}",
                    path.display()
                ),
                (Some(path), CorpusOrigin::Prepared) => {
                    writeln!(stderr, "corpus: prepared and reading {}", path.display())
                }
                (Some(path), CorpusOrigin::Addressed) => {
                    writeln!(stderr, "corpus: reading {}", path.display())
                }
                (_, _) => writeln!(
                    stderr,
                    "corpus: analyzing the input directly; no prepared artifact was read or written"
                ),
            });
    }
    Ok(resolved)
}

pub(crate) fn resolve_matching(
    input: &QueryInputArgs,
    cache: &CacheArgs,
    matcher: &lingrep_core::fsm::CompiledCatalog,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<Option<ResolvedCorpus>, CliError> {
    if !matcher.requires_document_relations() || cache.cache || input.corpus.is_some() {
        return resolve(input, cache, &input.markdown, config, terminal, output).map(Some);
    }
    let root = input
        .root
        .as_ref()
        .filter(|path| path.as_path() != Path::new("-"))
        .filter(|_| input.direct_format() == lingrep_core::corpus::CorpusFormat::Conllu)
        .ok_or_else(|| {
            CliError::InvalidArgs(
                "document relation queries require a CoNLL-U filesystem input or --corpus".into(),
            )
        })?;
    let temporary = tempfile::Builder::new()
        .prefix("lingrep-relations-")
        .tempdir()?;
    let request = BuildRequest {
        root: root.clone(),
        output: Some(temporary.path().join("query.lingcorpus")),
        dict_path: input.dict_path.clone(),
        markdown: input.markdown.resolve().map_err(CliError::InvalidArgs)?,
        input_format: Some(lingrep_core::corpus::CorpusFormat::Conllu),
        token_labels: None,
    };
    let artifact = ensure_artifact(
        &request,
        config,
        terminal,
        true,
        PublicationRole::IntermediateCommit,
        output,
    )?;
    Ok(artifact.map(|artifact| ResolvedCorpus {
        corpus: Some(artifact.into_path()),
        origin: CorpusOrigin::Temporary,
        _temporary: Some(temporary),
    }))
}

/// Analyzing ROOT directly: no artifact is read and none is written.
fn direct_run() -> ResolvedCorpus {
    ResolvedCorpus {
        corpus: None,
        origin: CorpusOrigin::Direct,
        _temporary: None,
    }
}

/// What the decision settles without reading anything.
#[derive(Debug)]
pub(crate) enum Preflight {
    /// Settled: this is the corpus, whatever is on disk.
    Decided(ResolvedCorpus),
    /// Not settled: look beside this root for a matching artifact.
    Search(PathBuf),
    /// Not settled: `--corpus` is spelled as a corpus name.
    Named(crate::corpus_store::Reference),
}

/// Settles explicit/direct inputs and identifies named roots that may be cached.
pub(crate) fn preflight(input: &QueryInputArgs, cache: &CacheArgs) -> Result<Preflight, CliError> {
    if let Some(reference) = input
        .corpus
        .as_deref()
        .and_then(Path::to_str)
        .and_then(crate::corpus_store::Reference::parse)
    {
        return Ok(Preflight::Named(reference));
    }
    if let Some(path) = &input.corpus {
        return Ok(Preflight::Decided(ResolvedCorpus {
            corpus: Some(path.clone()),
            origin: CorpusOrigin::Addressed,
            _temporary: None,
        }));
    }
    if cache.cache
        && let Some(root) = &input.root
    {
        if root == Path::new("-") {
            return Err(CliError::InvalidArgs(
                "--cache requires a filesystem ROOT; stdin cannot be reopened".into(),
            ));
        }
        return Ok(Preflight::Search(root.clone()));
    }
    Ok(Preflight::Decided(direct_run()))
}

fn decide(
    input: &QueryInputArgs,
    cache: &CacheArgs,
    markdown: &MarkdownReaderArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<ResolvedCorpus, CliError> {
    let request = match preflight(input, cache)? {
        Preflight::Decided(resolved) => return Ok(resolved),
        Preflight::Search(root) => BuildRequest {
            root,
            output: None,
            dict_path: input.dict_path.clone(),
            markdown: markdown.resolve().map_err(CliError::InvalidArgs)?,
            input_format: input.input_format,
            token_labels: None,
        },
        Preflight::Named(reference) => {
            return Ok(
                match crate::corpus_store::resolve(&reference, config, terminal, output)? {
                    Some(EnsuredArtifact::Reused(path)) => ResolvedCorpus {
                        origin: CorpusOrigin::Reused,
                        _temporary: None,
                        corpus: Some(path),
                    },
                    Some(EnsuredArtifact::Prepared(path)) => ResolvedCorpus {
                        origin: CorpusOrigin::Prepared,
                        _temporary: None,
                        corpus: Some(path),
                    },
                    None => direct_run(),
                },
            );
        }
    };
    let found = ensure_artifact(
        &request,
        config,
        terminal,
        true,
        PublicationRole::IntermediateCommit,
        output,
    );
    // Caching is explicit, so lookup and preparation failures must be visible
    // rather than silently changing the requested execution mode.
    let found = found?;
    match found {
        Some(EnsuredArtifact::Reused(path)) => Ok(ResolvedCorpus {
            origin: CorpusOrigin::Reused,
            _temporary: None,
            corpus: Some(path),
        }),
        Some(EnsuredArtifact::Prepared(path)) => Ok(ResolvedCorpus {
            origin: CorpusOrigin::Prepared,
            _temporary: None,
            corpus: Some(path),
        }),
        // Cancelled, or nothing to reuse and nothing asked to be built. A
        // cancelled run stops at the terminal's own check; an absent artifact
        // is simply a direct run.
        None => Ok(direct_run()),
    }
}

#[cfg(test)]
mod tests {
    // Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
    #![allow(clippy::panic, clippy::unwrap_used)]

    use super::*;

    fn input(root: Option<&str>) -> QueryInputArgs {
        QueryInputArgs {
            dict_path: None,
            corpus: None,
            markdown: MarkdownReaderArgs::default(),
            root: root.map(PathBuf::from),
            input_format: None,
        }
    }

    fn decided(args: &QueryInputArgs, cache: &CacheArgs) -> ResolvedCorpus {
        match preflight(args, cache).unwrap() {
            Preflight::Decided(resolved) => resolved,
            other => panic!("expected a decision without reading, got {other:?}"),
        }
    }

    #[test]
    fn an_addressed_artifact_is_taken_as_spelled() {
        let mut args = input(None);
        args.corpus = Some(PathBuf::from("corpus.lingcorpus"));
        let resolved = decided(&args, &CacheArgs::default());
        assert_eq!(resolved.origin, CorpusOrigin::Addressed);
        assert_eq!(
            resolved.corpus.as_deref(),
            Some(Path::new("corpus.lingcorpus"))
        );
    }

    #[test]
    fn default_declines_an_artifact_without_looking_for_one() {
        let args = input(Some("corpus.jsonl"));
        let resolved = decided(&args, &CacheArgs::default());
        assert_eq!(resolved.origin, CorpusOrigin::Direct);
        assert_eq!(resolved.corpus, None);
    }

    /// A filesystem root is cached only when requested.
    #[test]
    fn cache_searches_for_a_filesystem_root() {
        let args = input(Some("corpus.jsonl"));
        match preflight(&args, &CacheArgs { cache: true }).unwrap() {
            Preflight::Search(root) => assert_eq!(root, PathBuf::from("corpus.jsonl")),
            other => panic!("expected a search, got {other:?}"),
        }
    }

    #[test]
    fn stdin_resolves_directly_by_default() {
        let input = input(Some("-"));
        assert_eq!(
            decided(&input, &CacheArgs::default()).origin,
            CorpusOrigin::Direct
        );
    }
}
