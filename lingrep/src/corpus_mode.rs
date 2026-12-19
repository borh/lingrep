//! Selects whether a query reads `ROOT` directly or opens a prepared artifact.
//!
//! Filesystem queries analyze `ROOT` directly by default; `--cache` hashes `ROOT` to reuse or
//! build a compatible artifact beside it using the same build request as `corpus build`.

use std::io::Write;
use std::path::{Path, PathBuf};

use lingrep_cli_common::MarkdownReaderArgs;

use crate::cli::{CacheArgs, ExecutionCliConfig, QueryInputArgs};
use crate::commands::corpus::{BuildRequest, EnsuredArtifact, PublicationRole, ensure_artifact};
use crate::error::CliError;
use crate::output::sanitize_terminal;
use crate::presentation::{OutputMode, ProgressMode};
use crate::terminal::TerminalArbiter;

/// Selected corpus artifact (if any) and how it was chosen.
#[derive(Debug)]
#[non_exhaustive]
pub struct ResolvedCorpus {
    /// The artifact to read, or `None` to analyze ROOT directly.
    pub corpus: Option<PathBuf>,
    /// How the corpus was selected (for human status output; protocol records use `RunCorpus`).
    pub origin: CorpusOrigin,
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

/// Selects whether a query reads a prepared artifact or analyzes `ROOT` directly, writing status
/// output to stderr as configured.
///
/// `markdown` is hashed into the source identity matched by `--cache`.
pub fn resolve(
    input: &QueryInputArgs,
    cache: &CacheArgs,
    markdown: &MarkdownReaderArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<ResolvedCorpus, CliError> {
    let resolved = decide(input, cache, markdown, config, terminal, output)?;
    if let (Selection::Prepared(path), OutputMode::Human) = (&resolved, output) {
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
        let _ = config.stderr.diagnostic(|stderr| match &resolved {
            Selection::Reused(path) => writeln!(
                stderr,
                "corpus: reusing the prepared artifact at {}",
                path.display()
            ),
            Selection::Prepared(path) => {
                writeln!(stderr, "corpus: prepared and reading {}", path.display())
            }
            Selection::Addressed(path) => {
                writeln!(stderr, "corpus: reading {}", path.display())
            }
            Selection::Direct => writeln!(
                stderr,
                "corpus: analyzing the input directly; no prepared artifact was read or written"
            ),
        });
    }
    Ok(resolved.into())
}

#[derive(Debug)]
enum Selection {
    Direct,
    Addressed(PathBuf),
    Reused(PathBuf),
    Prepared(PathBuf),
}

impl From<Selection> for ResolvedCorpus {
    fn from(selection: Selection) -> Self {
        let (corpus, origin) = match selection {
            Selection::Direct => (None, CorpusOrigin::Direct),
            Selection::Addressed(path) => (Some(path), CorpusOrigin::Addressed),
            Selection::Reused(path) => (Some(path), CorpusOrigin::Reused),
            Selection::Prepared(path) => (Some(path), CorpusOrigin::Prepared),
        };
        Self { corpus, origin }
    }
}

pub(crate) enum MatchingCorpus {
    Direct,
    Persistent(PathBuf),
    Temporary {
        path: PathBuf,
        _directory: tempfile::TempDir,
    },
}

impl MatchingCorpus {
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::Direct => None,
            Self::Persistent(path) | Self::Temporary { path, .. } => Some(path),
        }
    }
}

pub(crate) fn resolve_matching(
    input: &QueryInputArgs,
    cache: &CacheArgs,
    matcher: &lingrep_core::fsm::CompiledCatalog,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<Option<MatchingCorpus>, CliError> {
    if !matcher.requires_document_relations() || cache.cache || input.corpus.is_some() {
        let resolved = resolve(input, cache, &input.markdown, config, terminal, output)?;
        return Ok(Some(
            resolved
                .corpus
                .map_or(MatchingCorpus::Direct, MatchingCorpus::Persistent),
        ));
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
    Ok(artifact.map(|artifact| MatchingCorpus::Temporary {
        path: artifact.into_path(),
        _directory: temporary,
    }))
}

/// Resolution outcome determined from CLI arguments before opening any corpus.
#[derive(Debug)]
pub(crate) enum Preflight {
    Direct,
    Addressed(PathBuf),
    /// Look beside this root for a matching artifact.
    Search(PathBuf),
    /// `--corpus` parses as a saved corpus name.
    Named(crate::corpus_store::Reference),
}

/// Classifies explicit and direct inputs before reading the filesystem.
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
        return Ok(Preflight::Addressed(path.clone()));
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
    Ok(Preflight::Direct)
}

fn decide(
    input: &QueryInputArgs,
    cache: &CacheArgs,
    markdown: &MarkdownReaderArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<Selection, CliError> {
    let found = match preflight(input, cache)? {
        Preflight::Direct => return Ok(Selection::Direct),
        Preflight::Addressed(path) => return Ok(Selection::Addressed(path)),
        Preflight::Search(root) => ensure_artifact(
            &BuildRequest {
                root,
                output: None,
                dict_path: input.dict_path.clone(),
                markdown: markdown.resolve().map_err(CliError::InvalidArgs)?,
                input_format: input.input_format,
                token_labels: None,
            },
            config,
            terminal,
            true,
            PublicationRole::IntermediateCommit,
            output,
        )?,
        Preflight::Named(reference) => {
            crate::corpus_store::resolve(&reference, config, terminal, output)?
        }
    };
    Ok(match found {
        Some(EnsuredArtifact::Reused(path)) => Selection::Reused(path),
        Some(EnsuredArtifact::Prepared(path)) => Selection::Prepared(path),
        None => Selection::Direct,
    })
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

    #[test]
    fn an_addressed_artifact_is_taken_as_spelled() {
        let mut args = input(None);
        args.corpus = Some(PathBuf::from("corpus.lingcorpus"));
        assert!(matches!(preflight(&args, &CacheArgs::default()).unwrap(),
            Preflight::Addressed(path) if path == Path::new("corpus.lingcorpus")));
    }

    #[test]
    fn default_mode_resolves_filesystem_root_directly() {
        let args = input(Some("corpus.jsonl"));
        assert!(matches!(
            preflight(&args, &CacheArgs::default()).unwrap(),
            Preflight::Direct
        ));
    }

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
        assert!(matches!(
            preflight(&input, &CacheArgs::default()).unwrap(),
            Preflight::Direct
        ));
    }
}
