//! Named corpora: a name, and the record of every artifact it has resolved to.
//!
//! Each name has one append-only file. A line records the build options in
//! force and the artifact they selected, so the name's current meaning is its
//! last line and its earlier meanings stay addressable as `NAME@ANALYSIS`.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use lingrep_cli_common::MarkdownReaderArgs;
use lingrep_core::corpus::CorpusFormat;
use lingrep_corpus::CorpusArtifact;
use serde::{Deserialize, Serialize};

use crate::cli::{CorpusBuildArgs, CurrentInputArgs, ExecutionCliConfig, ResourceArgs};
use crate::commands::corpus::{BuildRequest, EnsuredArtifact, PublicationRole, ensure_artifact};
use crate::error::CliError;
use crate::presentation::OutputMode;
use crate::terminal::TerminalArbiter;

const RESOLUTION_SCHEMA: &str = "lingrep.corpus-resolution/v1";

/// One named corpus: its source and the `corpus build` options that decide
/// which artifact answers to that source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    root: PathBuf,
    input_format: Option<String>,
    dict_path: Option<PathBuf>,
    md_include_sections: Option<String>,
    md_exclude_sections: Option<String>,
    md_self_labels: Option<String>,
    md_recover_conversion_artifacts: bool,
    token_labels: Option<String>,
    /// The `corpus build` options that select the analyzer, as command-line
    /// arguments with absolute paths. Empty for the default analyzer.
    #[serde(default)]
    analyzer_arguments: Vec<String>,
}

/// `--flag=value` for a value-enum option that differs from its default.
fn choice<T: ValueEnum + Default + PartialEq>(flag: &str, value: T) -> Option<String> {
    (value != T::default())
        .then(|| value.to_possible_value())
        .flatten()
        .map(|name| format!("--{flag}={}", name.get_name()))
}

impl Entry {
    /// Records the options of a completed `corpus build`, with paths made
    /// absolute so the entry means the same from any working directory.
    pub(crate) fn of_build(args: &CorpusBuildArgs) -> Result<Self, CliError> {
        let absolute = |path: &Path| std::path::absolute(path).map_err(CliError::Io);
        let token_labels = match args
            .token_labels
            .as_deref()
            .map(|spec| spec.split_once('='))
        {
            None => None,
            Some(Some((attribute, file))) => Some(format!(
                "{attribute}={}",
                absolute(Path::new(file))?.display()
            )),
            Some(None) => args.token_labels.clone(),
        };
        let resources = &args.resources;
        let file = |flag: &str, path: &Option<PathBuf>| {
            path.as_deref()
                .map(|path| Ok::<_, CliError>(format!("--{flag}={}", absolute(path)?.display())))
                .transpose()
        };
        let analyzer_arguments = [
            choice("normalization", resources.normalization),
            choice("analyzer", resources.analyzer),
            choice("profile", resources.profile),
            choice("segmentation", resources.segmentation),
            file("sudachi-dict", &resources.sudachi_dict)?,
            file("sudachi-resources", &resources.sudachi_resources)?,
            resources
                .sudachi_split
                .and_then(|split| split.to_possible_value())
                .map(|name| format!("--sudachi-split={}", name.get_name())),
            resources
                .sudachi_edition
                .and_then(|edition| edition.to_possible_value())
                .map(|name| format!("--sudachi-edition={}", name.get_name())),
            file("analyzer-config", &resources.analyzer_config)?,
        ]
        .into_iter()
        .flatten()
        .collect();
        Ok(Self {
            analyzer_arguments,
            root: absolute(&args.root)?,
            input_format: args.input_format.and_then(|format| {
                format
                    .to_possible_value()
                    .map(|value| value.get_name().to_owned())
            }),
            dict_path: args.dict_path.as_deref().map(absolute).transpose()?,
            md_include_sections: args.markdown.md_include_sections.clone(),
            md_exclude_sections: args.markdown.md_exclude_sections.clone(),
            md_self_labels: args.markdown.md_self_labels.clone(),
            md_recover_conversion_artifacts: args.markdown.md_recover_conversion_artifacts,
            token_labels,
        })
    }

    fn markdown(&self) -> MarkdownReaderArgs {
        MarkdownReaderArgs {
            md_include_sections: self.md_include_sections.clone(),
            md_exclude_sections: self.md_exclude_sections.clone(),
            md_self_labels: self.md_self_labels.clone(),
            md_recover_conversion_artifacts: self.md_recover_conversion_artifacts,
        }
    }

    fn input_format(&self) -> Result<Option<CorpusFormat>, CliError> {
        self.input_format
            .as_deref()
            .map(|name| CorpusFormat::from_str(name, false))
            .transpose()
            .map_err(|error| CliError::Corpus(format!("corpus entry input format: {error}")))
    }

    /// The build this entry describes.
    pub(crate) fn build_request(&self) -> Result<BuildRequest, CliError> {
        Ok(BuildRequest {
            root: self.root.clone(),
            output: None,
            dict_path: self.dict_path.clone(),
            markdown: self.markdown().resolve().map_err(CliError::InvalidArgs)?,
            input_format: self.input_format()?,
            token_labels: self.token_labels.clone(),
        })
    }

    /// The `corpus build` command line that repeats this build under `name`.
    fn build_command(&self, name: &str) -> String {
        let quote = lingrep_cli_common::quote_posix;
        let mut words = vec![
            "ling corpus build".to_owned(),
            format!("--name={}", quote(name)),
        ];
        if let Some(format) = &self.input_format {
            words.push(format!("--input-format={format}"));
        }
        if let Some(dictionary) = &self.dict_path {
            words.push(format!(
                "--dict-path={}",
                quote(&dictionary.display().to_string())
            ));
        }
        for (flag, value) in [
            ("md-include-sections", &self.md_include_sections),
            ("md-exclude-sections", &self.md_exclude_sections),
            ("md-self-labels", &self.md_self_labels),
            ("token-labels", &self.token_labels),
        ] {
            if let Some(value) = value {
                words.push(quote(&format!("--{flag}={value}")));
            }
        }
        if self.md_recover_conversion_artifacts {
            words.push("--md-recover-conversion-artifacts".to_owned());
        }
        words.extend(
            self.analyzer_arguments
                .iter()
                .map(|argument| quote(argument)),
        );
        words.push(quote(&self.root.display().to_string()));
        words.join(" ")
    }

    /// `base` with the analyzer this entry records in place of its own.
    pub(crate) fn config(&self, base: &ExecutionCliConfig) -> Result<ExecutionCliConfig, CliError> {
        if self.analyzer_arguments.is_empty() {
            return Ok(base.clone());
        }
        let recorded = crate::cli::Cli::try_parse_from(
            ["ling", "corpus", "build"]
                .into_iter()
                .map(std::ffi::OsString::from)
                .chain(self.analyzer_arguments.iter().map(std::ffi::OsString::from))
                .chain([self.root.clone().into_os_string()]),
        )
        .map_err(|error| CliError::Corpus(format!("recorded analyzer options: {error}")))?
        .execution_config()?;
        Ok(ExecutionCliConfig {
            analyzer: recorded.analyzer,
            profile: recorded.profile,
            segmentation: recorded.segmentation,
            normalization: recorded.normalization,
            ..base.clone()
        })
    }

    /// The source and the inputs that select its current artifact.
    pub(crate) fn current_inputs(&self) -> Result<(PathBuf, CurrentInputArgs), CliError> {
        Ok((
            self.root.clone(),
            CurrentInputArgs {
                dict_path: self.dict_path.clone(),
                input_format: self.input_format()?,
                resources: ResourceArgs::default(),
                markdown: self.markdown(),
            },
        ))
    }
}

/// The directory holding one file per named corpus: `LINGREP_CORPUS_HOME`,
/// else `lingrep/corpora` under `XDG_DATA_HOME` or `~/.local/share`.
pub(crate) fn directory() -> Option<PathBuf> {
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
pub(crate) struct Reference {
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
    pub(crate) fn parse(value: &str) -> Option<Self> {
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

/// One line of a name's file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolution {
    schema: String,
    at_unix_seconds: u64,
    /// The build that produced the artifact. Absent when the artifact was
    /// named without its source, as on a server that receives a built copy.
    #[serde(default)]
    definition: Option<Entry>,
    /// The artifact's analysis identity, in hexadecimal.
    analysis: String,
    artifact: PathBuf,
}

fn history_path(name: &str) -> Result<PathBuf, CliError> {
    let Some(Reference {
        name,
        analysis: None,
    }) = Reference::parse(name)
    else {
        return Err(CliError::InvalidArgs(format!(
            "'{name}' cannot name a corpus; use 1 to 64 letters or digits, '_' or '-'"
        )));
    };
    let directory = directory().ok_or_else(|| {
        CliError::InvalidArgs(
            "named corpora need LINGREP_CORPUS_HOME, XDG_DATA_HOME or HOME to locate the corpus store"
                .into(),
        )
    })?;
    Ok(directory.join(format!("{name}.jsonl")))
}

fn history(name: &str) -> Result<Vec<Resolution>, CliError> {
    let path = history_path(name)?;
    let text = std::fs::read_to_string(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            CliError::InvalidArgs(format!(
                "--corpus '{name}' is not a corpus named in {}; name one with \
                 `ling corpus build --name {name} ROOT`, or write a path as './{name}'",
                path.parent().unwrap_or(Path::new(".")).display()
            ))
        } else {
            CliError::Io(error)
        }
    })?;
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let resolution: Resolution = serde_json::from_str(line)
                .map_err(|error| CliError::Corpus(format!("{}: {error}", path.display())))?;
            if resolution.schema == RESOLUTION_SCHEMA {
                Ok(resolution)
            } else {
                Err(CliError::Corpus(format!(
                    "{}: unsupported schema '{}'",
                    path.display(),
                    resolution.schema
                )))
            }
        })
        .collect()
}

/// The hexadecimal analysis identity of the artifact at `path`.
pub(crate) fn analysis_of(path: &Path) -> Result<String, CliError> {
    use std::fmt::Write as _;
    Ok(CorpusArtifact::open(path)?
        .analysis_identity()
        .as_bytes()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        }))
}

/// Appends what `name` resolved to, unless its last line already says so.
pub(crate) fn record(
    name: &str,
    definition: Option<&Entry>,
    artifact: &Path,
) -> Result<(), CliError> {
    let path = history_path(name)?;
    let artifact = std::path::absolute(artifact).map_err(CliError::Io)?;
    let analysis = analysis_of(&artifact)?;
    if path.exists()
        && history(name)?.last().is_some_and(|last| {
            last.definition.as_ref() == definition
                && last.analysis == analysis
                && last.artifact == artifact
        })
    {
        return Ok(());
    }
    let mut line = serde_json::to_string(&Resolution {
        schema: RESOLUTION_SCHEMA.to_owned(),
        at_unix_seconds: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs()),
        definition: definition.cloned(),
        analysis,
        artifact,
    })
    .map_err(|error| CliError::Io(error.into()))?;
    line.push('\n');
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(CliError::Io)?;
    // One `write` of one line in append mode, so concurrent resolutions
    // interleave whole lines.
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| file.write_all(line.as_bytes()))
        .map_err(CliError::Io)
}

/// The build `name` currently stands for.
pub(crate) fn lookup(name: &str) -> Result<Entry, CliError> {
    history(name)?
        .pop()
        .and_then(|last| last.definition)
        .ok_or_else(|| {
            CliError::Corpus(format!(
                "corpus '{name}' was named without its source, so there is no build to repeat"
            ))
        })
}

/// The artifact `reference` stands for.
///
/// `NAME` reads the source, reuses or prepares its current artifact, and
/// records the result. When the source is not on this machine, `NAME` is the
/// artifact its last line records. `NAME@ANALYSIS` reads only the record and
/// returns the artifact stored under that analysis identity.
pub(crate) fn resolve(
    reference: &Reference,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<Option<EnsuredArtifact>, CliError> {
    let name = &reference.name;
    let Some(prefix) = &reference.analysis else {
        let Some(last) = history(name)?.pop() else {
            return Err(CliError::Corpus(format!(
                "corpus '{name}' has an empty record"
            )));
        };
        let Some(definition) = last.definition.as_ref().filter(|entry| entry.root.exists()) else {
            return match analysis_of(&last.artifact) {
                Ok(found) if found == last.analysis => {
                    Ok(Some(EnsuredArtifact::Reused(last.artifact)))
                }
                Ok(found) => Err(CliError::Corpus(format!(
                    "{} holds analysis {found}, not the {} recorded for corpus '{name}'",
                    last.artifact.display(),
                    last.analysis
                ))),
                Err(error) => Err(CliError::Corpus(format!(
                    "corpus '{name}' has no source on this machine and its artifact {} cannot be \
                     read: {error}. Where the source is, run `{}`, copy the artifact here, and \
                     run `ling corpus name {name} ARTIFACT`",
                    last.artifact.display(),
                    last.definition.as_ref().map_or_else(
                        || format!("ling corpus build --name {name} ROOT"),
                        |entry| entry.build_command(name)
                    )
                ))),
            };
        };
        let found = ensure_artifact(
            &definition.build_request()?,
            &definition.config(config)?,
            terminal,
            true,
            PublicationRole::IntermediateCommit,
            output,
        )?;
        if let Some(EnsuredArtifact::Reused(path) | EnsuredArtifact::Prepared(path)) = &found {
            record(name, Some(definition), path)?;
        }
        return Ok(found);
    };
    let mut matching = history(name)?
        .into_iter()
        .filter(|resolution| resolution.analysis.starts_with(prefix.as_str()))
        .collect::<Vec<_>>();
    let Some(last) = matching.pop() else {
        return Err(CliError::InvalidArgs(format!(
            "corpus '{name}' has never resolved to an analysis beginning {prefix}"
        )));
    };
    if matching.iter().any(|other| other.analysis != last.analysis) {
        return Err(CliError::InvalidArgs(format!(
            "'{prefix}' begins more than one analysis identity of corpus '{name}'; write more digits"
        )));
    }
    if !last.artifact.exists() {
        return Err(CliError::Corpus(format!(
            "corpus '{name}' resolved to analysis {} at {}, which is no longer there",
            last.analysis,
            last.artifact.display()
        )));
    }
    if analysis_of(&last.artifact)? != last.analysis {
        return Err(CliError::Corpus(format!(
            "{} no longer holds analysis {}",
            last.artifact.display(),
            last.analysis
        )));
    }
    Ok(Some(EnsuredArtifact::Reused(last.artifact)))
}
