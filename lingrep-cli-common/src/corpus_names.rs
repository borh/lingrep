//! The record of named corpora, shared by `ling` and `lingrep-web`.
//!
//! Each name has one append-only file, `NAME.jsonl`, of [`Line`]s. `ling`
//! appends to it; both binaries read it with [`read`].

use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use lingrep_corpus::{CorpusArtifact, format_identity};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The schema of every line this release writes and reads.
pub const SCHEMA: &str = "lingrep.corpus-resolution/v1";

/// The most characters a corpus name has.
pub const MAX_NAME_CHARS: usize = 64;

/// The directory holding one file per named corpus: `LINGREP_CORPUS_HOME`,
/// else `lingrep/corpora` under `XDG_DATA_HOME` or `~/.local/share`. A
/// relative value is ignored, as the XDG specification requires of
/// `XDG_DATA_HOME`, so the store does not move with the working directory.
#[must_use]
pub fn directory() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|value| value.is_absolute())
    };
    absolute("LINGREP_CORPUS_HOME").or_else(|| {
        let data_home =
            absolute("XDG_DATA_HOME").or_else(|| Some(absolute("HOME")?.join(".local/share")))?;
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
    /// Reads `value` as a reference by its spelling alone: letters or digits
    /// of any script, `_` or `-`, beginning with a letter or digit, optionally
    /// followed by `@` and hexadecimal digits. Anything else, including every
    /// value with `/` or `.`, is a path. A name longer than
    /// [`MAX_NAME_CHARS`] is still a reference, so that [`record_path`]
    /// rejects it rather than reading it as a path. The name is
    /// NFC-normalized, so one name typed in two Unicode forms selects one
    /// record.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let (name, analysis) = match value.split_once('@') {
            Some((name, analysis)) => (name, Some(analysis)),
            None => (value, None),
        };
        let name = lingrep_core::analysis::NormalizationPolicy::Nfc.apply(name.to_owned());
        let named = name.chars().next().is_some_and(char::is_alphanumeric)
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

    /// The line of `lines` this reference stands for: the last, or with an
    /// analysis prefix, the last line of the one analysis the prefix begins.
    ///
    /// # Errors
    ///
    /// Returns a message when there are no lines, or the prefix begins no
    /// recorded analysis or more than one.
    pub fn select<D>(&self, mut lines: Vec<Line<D>>) -> Result<Line<D>, String> {
        let name = &self.name;
        if let Some(prefix) = &self.analysis {
            lines.retain(|line| line.analysis.starts_with(prefix.as_str()));
            if let Some(last) = lines.last()
                && lines.iter().any(|line| line.analysis != last.analysis)
            {
                return Err(format!(
                    "'{prefix}' begins more than one analysis identity of corpus '{name}'; write more digits"
                ));
            }
        }
        lines.pop().ok_or_else(|| match &self.analysis {
            Some(prefix) => {
                format!("corpus '{name}' has never resolved to an analysis beginning {prefix}")
            }
            None => format!("corpus '{name}' has an empty record"),
        })
    }
}

/// One line of a name's record: what the name resolved to, and when.
///
/// `D` is the build that produced the artifact. `ling` reads it to rebuild;
/// a reader that only serves the artifact uses [`serde::de::IgnoredAny`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "D: Deserialize<'de>"))]
pub struct Line<D> {
    schema: String,
    at_unix_seconds: u64,
    /// The build that produced the artifact. Absent when the artifact was
    /// named without its source, as on a server that receives a built copy.
    #[serde(default)]
    pub definition: Option<D>,
    /// The artifact's analysis identity, in hexadecimal.
    pub analysis: String,
    pub artifact: PathBuf,
}

impl<D> Line<D> {
    /// A line recording, now, that the name resolved to `artifact`.
    pub fn new(definition: Option<D>, analysis: String, artifact: PathBuf) -> Self {
        Self {
            schema: SCHEMA.to_owned(),
            at_unix_seconds: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
            definition,
            analysis,
            artifact,
        }
    }

    /// Opens the recorded artifact to confirm it holds the recorded analysis.
    ///
    /// # Errors
    ///
    /// Returns a message when the artifact cannot be read or holds another
    /// analysis.
    pub fn verify(&self, name: &str) -> Result<(), String> {
        let artifact = CorpusArtifact::open(&self.artifact).map_err(|error| {
            format!(
                "corpus '{name}' resolved to analysis {} at {}, which cannot be read: {error}",
                self.analysis,
                self.artifact.display()
            )
        })?;
        let found = format_identity(artifact.analysis_identity().as_bytes());
        if found == self.analysis {
            Ok(())
        } else {
            Err(format!(
                "{} holds analysis {found}, not the {} recorded for corpus '{name}'",
                self.artifact.display(),
                self.analysis
            ))
        }
    }
}

/// The file recording `name` under `directory`.
///
/// # Errors
///
/// Returns a message when `name` is longer than [`MAX_NAME_CHARS`].
pub fn record_path(directory: &Path, name: &str) -> Result<PathBuf, String> {
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!(
            "a corpus name has at most {MAX_NAME_CHARS} characters; write a path as './{name}'"
        ));
    }
    Ok(directory.join(format!("{name}.jsonl")))
}

/// The lines of the record at `path`, or `None` when there is no record.
///
/// Ignores an incomplete append after the last newline.
///
/// # Errors
///
/// Returns a message, with the line number, when the file cannot be read or
/// a complete line is not a record line of [`SCHEMA`].
pub fn read<D: DeserializeOwned>(path: &Path) -> Result<Option<Vec<Line<D>>>, String> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    file.lock_shared()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    read_open_record(&mut file, path).map(|(lines, _)| Some(lines))
}

/// Reads complete lines and their byte length from a locked record positioned at the start.
///
/// # Errors
///
/// Returns the path and line number for a damaged complete line.
pub fn read_open_record<D: DeserializeOwned>(
    file: &mut File,
    path: &Path,
) -> Result<(Vec<Line<D>>, u64), String> {
    #[derive(Deserialize)]
    struct Schema {
        schema: String,
    }

    let mut reader = BufReader::new(file);
    let mut buffer = Vec::new();
    let mut lines = Vec::new();
    let mut complete_bytes = 0;
    for number in 1_u64.. {
        buffer.clear();
        let bytes = reader
            .read_until(b'\n', &mut buffer)
            .map_err(|error| format!("{}:{number}: {error}", path.display()))?;
        let Some(raw) = buffer.strip_suffix(b"\n") else {
            break;
        };
        complete_bytes += bytes as u64;
        let line = std::str::from_utf8(raw).map_err(|error| {
            format!(
                "{}:{number}: {error}; delete that line to use the name again",
                path.display()
            )
        })?;
        if line.trim().is_empty() {
            continue;
        }
        let malformed = |error: serde_json::Error| {
            format!(
                "{}:{number}: {error}; delete that line to use the name again",
                path.display()
            )
        };
        let schema = serde_json::from_str::<Schema>(line)
            .map_err(malformed)?
            .schema;
        if schema != SCHEMA {
            return Err(format!(
                "{}:{number}: unsupported record schema '{schema}'; this release reads {SCHEMA}",
                path.display()
            ));
        }
        lines.push(serde_json::from_str(line).map_err(malformed)?);
    }
    Ok((lines, complete_bytes))
}

/// The artifact `reference` stands for in the record under `directory`,
/// opened to confirm it holds the recorded analysis.
///
/// The source is not read, so `NAME` here is what the name last resolved to,
/// not what a rebuild would produce.
///
/// # Errors
///
/// Returns a message when the name has no readable record, [`Reference::select`]
/// fails, or [`Line::verify`] fails.
pub fn recorded_artifact(directory: &Path, reference: &Reference) -> Result<PathBuf, String> {
    let name = &reference.name;
    let path = record_path(directory, name)?;
    let lines = read::<serde::de::IgnoredAny>(&path)?
        .ok_or_else(|| format!("corpus '{name}' has no record at {}", path.display()))?;
    let line = reference.select(lines)?;
    line.verify(name)?;
    Ok(line.artifact)
}
