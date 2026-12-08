use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read as _, Write as _};

use lingrep_cli_common::{SafeText, quote_posix};
use serde_json::Value;

use super::CommandOutcome;
use crate::cli::{AnalyzerPackagesArgs, AnalyzerProvider};
use crate::error::{CliError, FailureCode};
use crate::presentation::OutputMode;
use crate::protocol::inventory::{AnalyzerLanguageData, AnalyzerPackagesEnvelope};

// The resources version used by Stanza 1.15.1 in requirements-cpu.txt.
const STANZA_RESOURCES: &str =
    "https://raw.githubusercontent.com/stanfordnlp/stanza-resources/main/resources_1.15.0.json";
const MAX_CATALOG_BYTES: u64 = 16 * 1024 * 1024;
pub(super) const STANZA_PROCESSORS: [&str; 4] = ["tokenize", "mwt", "pos", "lemma"];

fn stanza_catalog(args: &AnalyzerPackagesArgs) -> Result<Value, CliError> {
    let input: Box<dyn io::Read> = match &args.resources {
        Some(path) => Box::new(File::open(path).map_err(|source| CliError::InputIo {
            path: path.clone(),
            source,
        })?),
        None => Box::new(
            reqwest::blocking::Client::builder()
                .https_only(true)
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .and_then(|client| client.get(STANZA_RESOURCES).send())
                .and_then(reqwest::blocking::Response::error_for_status)
                .map_err(|error| CliError::CommandFailure {
                    code: FailureCode::Io,
                    message: format!("cannot load Stanza package catalog ({error}). Pass --resources FILE to read a local copy"),
                })?,
        ),
    };
    let mut bytes = Vec::new();
    input.take(MAX_CATALOG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CATALOG_BYTES {
        return Err(CliError::Parse(
            "Stanza package catalog exceeds 16 MiB".into(),
        ));
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| CliError::Parse(format!("invalid Stanza package catalog: {error}")))?;
    if !value.is_object() {
        return Err(CliError::Parse(
            "Stanza package catalog must be a JSON object".into(),
        ));
    }
    Ok(value)
}

fn stanza_language(catalog: &Value, language: &str, detail: bool) -> Option<AnalyzerLanguageData> {
    let mut spec = catalog.get(language)?;
    if let Some(alias) = spec["alias"].as_str() {
        spec = catalog.get(alias)?;
    }
    spec["tokenize"].as_object()?;
    let name = spec["lang_name"].as_str().unwrap_or(language).to_owned();
    let mut packages = BTreeMap::new();
    let mut defaults = BTreeMap::new();
    if detail {
        for processor in STANZA_PROCESSORS {
            if let Some(choices) = spec[processor].as_object() {
                let mut choices = choices.keys().cloned().collect::<Vec<_>>();
                choices.sort();
                if let Some(default) = spec["default_processors"][processor]
                    .as_str()
                    .or_else(|| spec["packages"]["default"][processor].as_str())
                    && choices.iter().any(|choice| choice == default)
                {
                    defaults.insert(processor.to_owned(), default.to_owned());
                }
                packages.insert(processor.to_owned(), choices);
            }
        }
    }
    Some(AnalyzerLanguageData {
        provider: "stanza".into(),
        language: language.to_owned(),
        name,
        packages,
        defaults,
    })
}

pub fn run(args: &AnalyzerPackagesArgs, output: OutputMode) -> Result<CommandOutcome, CliError> {
    let mut languages = match args.provider {
        AnalyzerProvider::Ginza => {
            if args.resources.is_some()
                || args
                    .language
                    .as_deref()
                    .is_some_and(|language| language != "ja")
            {
                return Err(CliError::InvalidArgs(
                    "GiNZA uses its fixed Japanese model. The --resources option applies to Stanza"
                        .into(),
                ));
            }
            vec![AnalyzerLanguageData {
                provider: "ginza".into(),
                language: "ja".into(),
                name: "Japanese".into(),
                packages: BTreeMap::from([("model".into(), vec!["ja_ginza".into()])]),
                defaults: BTreeMap::from([("model".into(), "ja_ginza".into())]),
            }]
        }
        AnalyzerProvider::Stanza => {
            let catalog = stanza_catalog(args)?;
            if let Some(language) = &args.language {
                vec![stanza_language(&catalog, language, true).ok_or_else(|| {
                    CliError::InvalidArgs(format!(
                        "no Stanza packages for language '{language}'. Run `ling analyzer packages stanza` to list languages"
                    ))
                })?]
            } else {
                catalog
                    .as_object()
                    .into_iter()
                    .flat_map(|languages| languages.keys())
                    .filter_map(|language| stanza_language(&catalog, language, false))
                    .collect()
            }
        }
    };
    languages.sort_by(|left, right| left.language.cmp(&right.language));
    let mut writer = io::stdout().lock();
    for language in languages {
        if output == OutputMode::Jsonl {
            crate::protocol::write_jsonl(&mut writer, &AnalyzerPackagesEnvelope::new(language))?;
            continue;
        }
        writeln!(
            writer,
            "{}  {}",
            SafeText::from_untrusted(&language.language),
            SafeText::from_untrusted(&language.name)
        )
        .map_err(CliError::stdout)?;
        for (processor, choices) in &language.packages {
            writeln!(
                writer,
                "  {}  {}",
                SafeText::from_untrusted(processor),
                SafeText::from_untrusted(&choices.join(", "))
            )
            .map_err(CliError::stdout)?;
        }
        if args.provider == AnalyzerProvider::Stanza && !language.defaults.is_empty() {
            let flags = language
                .defaults
                .iter()
                .map(|(processor, package)| {
                    format!(
                        "--package {}",
                        quote_posix(&format!("{processor}={package}"))
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            writeln!(writer, "  defaults: {}", SafeText::from_untrusted(&flags))
                .map_err(CliError::stdout)?;
        }
    }
    writer.flush().map_err(CliError::stdout)?;
    Ok(CommandOutcome::Success)
}
