//! Named corpora: a name, and the record of every artifact it has resolved to.
//!
//! Each name has one append-only file. A line records the build options in
//! force and the artifact they selected, so the name's current meaning is its
//! last line and its earlier meanings stay addressable as `NAME@ANALYSIS`.

use std::collections::BTreeMap;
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

    /// `base` with the analyzer this entry records in place of its own. An
    /// entry without analyzer arguments records the default analyzer.
    pub(crate) fn config(&self, base: &ExecutionCliConfig) -> Result<ExecutionCliConfig, CliError> {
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
                token_labels: self.token_labels.clone(),
            },
        ))
    }
}

pub(crate) use lingrep_cli_common::corpus_names::Reference;
use lingrep_cli_common::corpus_names::{self, Line};

/// The file recording `name`. Fails when `name` cannot name a corpus or the
/// corpus store has no location.
pub(crate) fn history_path(name: &str) -> Result<PathBuf, CliError> {
    let Some(Reference {
        name,
        analysis: None,
    }) = Reference::parse(name)
    else {
        return Err(CliError::InvalidArgs(format!(
            "'{name}' cannot name a corpus; a name is letters or digits of any script, '_' or \
             '-', beginning with a letter or digit"
        )));
    };
    let directory = corpus_names::directory().ok_or_else(|| {
        CliError::InvalidArgs(
            "named corpora need an absolute LINGREP_CORPUS_HOME, XDG_DATA_HOME or HOME to \
             locate the corpus store"
                .into(),
        )
    })?;
    corpus_names::record_path(&directory, &name).map_err(CliError::InvalidArgs)
}

fn history(name: &str) -> Result<Vec<Line<Entry>>, CliError> {
    let path = history_path(name)?;
    corpus_names::read(&path)
        .map_err(CliError::Corpus)?
        .ok_or_else(|| {
            CliError::InvalidArgs(format!(
                "'{name}' is not a corpus named in {}. Run `ling corpus list` to see saved names, \
                 register one with `ling corpus build --name {name} ROOT`, or write a path as './{name}'",
                path.parent().unwrap_or(Path::new(".")).display()
            ))
        })
}

/// The hexadecimal analysis identity of the artifact at `path`.
pub(crate) fn analysis_of(path: &Path) -> Result<String, CliError> {
    Ok(lingrep_corpus::format_identity(
        CorpusArtifact::open(path)?.analysis_identity().as_bytes(),
    ))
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
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(CliError::Io)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(&path)
        .map_err(CliError::Io)?;
    file.lock().map_err(CliError::Io)?;
    let (lines, complete_bytes) =
        corpus_names::read_open_record::<Entry>(&mut file, &path).map_err(CliError::Corpus)?;
    if lines.last().is_some_and(|last| {
        last.definition.as_ref() == definition
            && last.analysis == analysis
            && last.artifact == artifact
    }) {
        return Ok(());
    }
    let mut line = serde_json::to_string(&Line::new(definition.cloned(), analysis, artifact))
        .map_err(|error| CliError::Io(error.into()))?;
    line.push('\n');
    file.set_len(complete_bytes).map_err(CliError::Io)?;
    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(complete_bytes))
        .map_err(CliError::Io)?;
    file.write_all(line.as_bytes()).map_err(CliError::Io)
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

/// What a reference stands for, decided from the record without building.
pub(crate) enum Decision {
    /// Build, or reuse, the current artifact of this recorded source.
    Build(Entry),
    /// The recorded artifact, opened and confirmed to hold its analysis.
    Recorded(PathBuf),
}

/// Decides what `reference` stands for.
///
/// `NAME` is a build of its recorded source when that source is on this
/// machine, and otherwise the artifact its last line records. `NAME@ANALYSIS`
/// reads only the record and is the artifact stored under that analysis
/// identity.
pub(crate) fn decide(reference: &Reference) -> Result<Decision, CliError> {
    if reference.analysis.is_some() {
        return recorded(reference).map(Decision::Recorded);
    }
    let name = &reference.name;
    let mut line = reference.select(history(name)?).map_err(CliError::Corpus)?;
    match line.definition.take() {
        Some(definition) if definition.root.exists() => Ok(Decision::Build(definition)),
        definition => {
            line.verify(name).map_err(|error| {
                CliError::Corpus(format!(
                    "{error}. The source of corpus '{name}' is not on this machine: where it is, \
                     run `{}`, copy the artifact here, and run `ling corpus name {name} ARTIFACT`",
                    definition.as_ref().map_or_else(
                        || format!("ling corpus build --name {name} ROOT"),
                        |entry| entry.build_command(name)
                    )
                ))
            })?;
            Ok(Decision::Recorded(line.artifact))
        }
    }
}

/// The artifact `reference` stands for, building it when [`decide`] says to,
/// and recording the result.
pub(crate) fn resolve(
    reference: &Reference,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<Option<EnsuredArtifact>, CliError> {
    let definition = match decide(reference)? {
        Decision::Recorded(artifact) => return Ok(Some(EnsuredArtifact::Reused(artifact))),
        Decision::Build(definition) => definition,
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
        record(&reference.name, Some(&definition), path)?;
    }
    Ok(found)
}

/// The artifact `reference` stands for in the record, without building.
pub(crate) fn recorded(reference: &Reference) -> Result<PathBuf, CliError> {
    let line = reference
        .select(history(&reference.name)?)
        .map_err(CliError::Corpus)?;
    line.verify(&reference.name).map_err(CliError::Corpus)?;
    Ok(line.artifact)
}

/// Every artifact a corpus name in the store stands for, by its canonical
/// path, with the names that stand for it.
fn name_records() -> Result<BTreeMap<String, PathBuf>, CliError> {
    let mut records = BTreeMap::new();
    let Some(directory) = corpus_names::directory() else {
        return Ok(records);
    };
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(records),
        Err(source) => {
            return Err(CliError::InputIo {
                path: directory,
                source,
            });
        }
    };
    for entry in entries {
        let path = entry
            .map_err(|source| CliError::InputIo {
                path: directory.clone(),
                source,
            })?
            .path();
        let Some(name) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .filter(|_| path.extension().is_some_and(|suffix| suffix == "jsonl"))
        else {
            continue;
        };
        records.insert(name.to_owned(), path);
    }
    Ok(records)
}

pub(crate) fn listed_names() -> Result<Vec<crate::protocol::inventory::CorpusNameData>, CliError> {
    use crate::protocol::inventory::CorpusNameData;

    Ok(name_records()?
        .into_iter()
        .map(|(name, path)| {
            let mut item = CorpusNameData {
                name,
                artifact: None,
                analysis: None,
                available: false,
                problem: None,
            };
            match corpus_names::read::<serde::de::IgnoredAny>(&path)
                .map(|lines| lines.and_then(|mut lines| lines.pop()))
            {
                Ok(Some(last)) => {
                    item.problem = last.verify(&item.name).err();
                    item.available = item.problem.is_none();
                    item.artifact = Some(last.artifact);
                    item.analysis = Some(last.analysis);
                }
                Ok(None) => item.problem = Some("no complete record".to_owned()),
                Err(error) => item.problem = Some(error),
            }
            item
        })
        .collect())
}

pub(crate) fn named_artifacts() -> Result<BTreeMap<PathBuf, Vec<String>>, CliError> {
    let mut named = BTreeMap::<PathBuf, Vec<String>>::new();
    for (name, path) in name_records()? {
        let last = corpus_names::read::<serde::de::IgnoredAny>(&path)
            .map_err(CliError::Corpus)?
            .and_then(|mut lines| lines.pop());
        if let Some(artifact) = last.and_then(|last| std::fs::canonicalize(last.artifact).ok()) {
            named.entry(artifact).or_default().push(name);
        }
    }
    for names in named.values_mut() {
        names.sort();
    }
    Ok(named)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Command, CorpusCommand};

    /// The analyzer a name stands for is the one it was built with, even when
    /// that is the default and the caller's configuration names another.
    #[test]
    fn an_entry_without_analyzer_arguments_records_the_default_analyzer() {
        let parse = |arguments: &[&str]| {
            Cli::try_parse_from(["ling", "corpus", "build"].iter().chain(arguments)).unwrap()
        };
        let built = parse(&["corpus.md"]);
        let entry = match &built.command {
            Command::Corpus(crate::cli::CorpusArgs {
                command: CorpusCommand::Build(args),
            }) => Some(Entry::of_build(args).unwrap()),
            _ => None,
        }
        .unwrap();
        let caller = parse(&["--normalization", "nfc", "corpus.md"])
            .execution_config()
            .unwrap();
        assert_eq!(
            entry.config(&caller).unwrap().normalization,
            built.execution_config().unwrap().normalization
        );
    }
}
