//! Reading the record of named corpora, shared by `ling` and `lingrep-web`.
//!
//! `ling` appends to `NAME.jsonl`; this module only reads it.

use std::path::{Path, PathBuf};

use lingrep_corpus::{CorpusArtifact, format_identity};
use serde::Deserialize;

/// The directory holding one file per named corpus: `LINGREP_CORPUS_HOME`,
/// else `lingrep/corpora` under `XDG_DATA_HOME` or `~/.local/share`.
#[must_use]
pub fn directory() -> Option<PathBuf> {
    let non_empty = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    non_empty("LINGREP_CORPUS_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            let data_home = non_empty("XDG_DATA_HOME").map(PathBuf::from).or_else(|| {
                non_empty("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })?;
            Some(data_home.join("lingrep").join("corpora"))
        })
}

/// A `--corpus` value that names a corpus: `NAME`, or `NAME@ANALYSIS` for the
/// artifact the name resolved to under that analysis identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub name: String,
    /// A hexadecimal prefix of the analysis identity.
    pub analysis: Option<String>,
}

impl Reference {
    /// Reads `value` as a reference by its spelling alone: 1 to 64 letters or
    /// digits of any script, `_` or `-`, optionally followed by `@` and
    /// hexadecimal digits. Anything else, including every value with `/` or
    /// `.`, is a path. The name is NFC-normalized, so one name typed in two
    /// Unicode forms selects one record.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let (name, analysis) = match value.split_once('@') {
            Some((name, analysis)) => (name, Some(analysis)),
            None => (value, None),
        };
        let name = lingrep_core::analysis::NormalizationPolicy::Nfc.apply(name.to_owned());
        let named = (1..=64).contains(&name.chars().count())
            && name
                .chars()
                .all(|letter| letter.is_alphanumeric() || letter == '_' || letter == '-');
        let pinned = analysis.is_none_or(|analysis| {
            !analysis.is_empty() && analysis.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
        (named && pinned).then(|| Self {
            name,
            analysis: analysis.map(str::to_ascii_lowercase),
        })
    }
}

/// The part of a record line a reader needs.
#[derive(Deserialize)]
struct Line {
    analysis: String,
    artifact: PathBuf,
}

/// The artifact `reference` stands for in the record under `directory`,
/// opened to confirm it holds the recorded analysis.
///
/// `NAME` is the last line's artifact; `NAME@ANALYSIS` is the artifact of the
/// one recorded analysis the prefix begins. The source is not read, so `NAME`
/// here is what the name last resolved to, not what a rebuild would produce.
///
/// # Errors
///
/// Returns a message when the name has no record, the prefix matches no
/// analysis or more than one, or the artifact is gone or holds another analysis.
pub fn recorded_artifact(directory: &Path, reference: &Reference) -> Result<PathBuf, String> {
    let name = &reference.name;
    let path = directory.join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).map_err(|error| {
        format!(
            "corpus '{name}' has no record at {}: {error}",
            path.display()
        )
    })?;
    let mut lines = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<Line>(line)
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(prefix) = &reference.analysis {
        lines.retain(|line| line.analysis.starts_with(prefix.as_str()));
        if let Some(last) = lines.last()
            && lines.iter().any(|line| line.analysis != last.analysis)
        {
            return Err(format!(
                "'{prefix}' begins more than one analysis identity of corpus '{name}'; write more digits"
            ));
        }
    }
    let Some(last) = lines.pop() else {
        return Err(match &reference.analysis {
            Some(prefix) => {
                format!("corpus '{name}' has never resolved to an analysis beginning {prefix}")
            }
            None => format!("corpus '{name}' has an empty record"),
        });
    };
    let artifact = CorpusArtifact::open(&last.artifact).map_err(|error| {
        format!(
            "corpus '{name}' resolved to analysis {} at {}, which cannot be read: {error}",
            last.analysis,
            last.artifact.display()
        )
    })?;
    let found = format_identity(artifact.analysis_identity().as_bytes());
    if found != last.analysis {
        return Err(format!(
            "{} holds analysis {found}, not the {} recorded for corpus '{name}'",
            last.artifact.display(),
            last.analysis
        ));
    }
    Ok(last.artifact)
}
