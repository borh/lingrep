//! Discover, inspect and search UniDic dictionaries.

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use lingrep_cli_common::SafeText;
use lingrep_core::analysis::{text_key, visit_unidic_fields};
use lingrep_core::dictionary::create_tokenizer_with_identity;
use lingrep_core::token_match::{AttributeKey, TokenAttributeIndex, TokenSequence};
use lingrep_corpus::CorpusArtifact;
use vibrato_rkyv::Tokenizer;
use vibrato_rkyv::dictionary::LexEntry;

use crate::cli::{
    DictionaryCandidatesArgs, DictionaryInstallArgs, DictionarySearchArgs, DictionarySelection,
};
use crate::error::CliError;
use crate::packaged_dictionaries::{
    DEFAULT, DICTIONARIES, MISSING_DICTIONARY_HINT, install, install_directory,
};
use crate::presentation::OutputMode;
use crate::protocol::dictionary::{
    DictionaryCatalogEnvelope, DictionaryCatalogEvent, DictionaryCorpusQuery,
    DictionaryCorpusToken, DictionaryEnvelope, DictionarySearchEnvelope, DictionarySearchEvent,
    EditionData, InspectionData, InstalledData, Lexicon, SearchComplete, SearchEntry, SearchField,
    SearchMatch, SearchRun,
};
use crate::protocol::write_jsonl;
use crate::terminal::TerminalArbiter;

use super::CommandOutcome;

fn require_text_or_json(mode: OutputMode, command: &'static str) -> Result<(), CliError> {
    if mode == OutputMode::Tsv {
        return Err(CliError::UnsupportedOutput {
            command,
            output: "tsv",
        });
    }
    Ok(())
}

pub fn run_list(mode: OutputMode) -> Result<CommandOutcome, CliError> {
    require_text_or_json(mode, "dictionary list")?;
    let directory = install_directory();
    let mut writer = io::stdout().lock();
    for dictionary in DICTIONARIES {
        let installed_path = directory
            .as_ref()
            .map(|directory| directory.join(dictionary.file_name))
            .filter(|path| path.is_file())
            .map(|path| path.display().to_string());
        if mode == OutputMode::Jsonl {
            write_jsonl(
                &mut writer,
                &DictionaryCatalogEnvelope::new(DictionaryCatalogEvent::Edition(EditionData {
                    name: dictionary.name.into(),
                    file_name: dictionary.file_name.into(),
                    license: dictionary.license.into(),
                    blake3: dictionary.blake3.into(),
                    default: dictionary == DEFAULT,
                    installed_path,
                })),
            )?;
        } else {
            let default = if dictionary == DEFAULT {
                " (default)"
            } else {
                ""
            };
            let status = if installed_path.is_some() {
                "installed"
            } else {
                "available"
            };
            writeln!(
                writer,
                "{}{default}  {}  {status}",
                dictionary.name, dictionary.license
            )
            .map_err(CliError::stdout)?;
        }
    }
    writer.flush().map_err(CliError::stdout)?;
    Ok(CommandOutcome::Success)
}

fn dictionary_path(selection: &DictionarySelection) -> Result<PathBuf, CliError> {
    if let Some(name) = selection.name {
        return install_directory()
            .map(|directory| directory.join(name.0.file_name))
            .filter(|path| path.is_file())
            .ok_or_else(|| {
                CliError::InvalidArgs(format!(
                    "UniDic edition '{}' is unavailable locally. Run `ling dictionary install {}`.",
                    name.0.name, name.0.name
                ))
            });
    }
    selection.dictionary.resolve().ok_or_else(|| {
        CliError::InvalidArgs(format!("No dictionary selected. {MISSING_DICTIONARY_HINT}"))
    })
}

fn feature_columns() -> impl Iterator<Item = &'static str> {
    TokenAttributeIndex::ALL[..=TokenAttributeIndex::AModType as usize]
        .iter()
        .map(|column| column.pattern_key())
        .chain(["lid", "lemmaid"])
}

fn open_dictionary(
    selection: &DictionarySelection,
) -> Result<(Tokenizer, InspectionData), CliError> {
    read_dictionary(&dictionary_path(selection)?)
}

fn read_dictionary(path: &Path) -> Result<(Tokenizer, InspectionData), CliError> {
    let path = path
        .to_str()
        .ok_or_else(|| CliError::InvalidArgs("dictionary path must be valid UTF-8".into()))?;
    let (tokenizer, digest) = create_tokenizer_with_identity(path)
        .map_err(|error| CliError::Dictionary(error.to_string()))?;
    let blake3 = crate::direct_source::encode_digest(&digest);
    let edition = DICTIONARIES.iter().find(|entry| entry.blake3 == blake3);
    let inspection = InspectionData {
        bytes_on_disk: std::fs::metadata(path)
            .map_err(|source| CliError::InputIo {
                path: path.into(),
                source,
            })?
            .len(),
        path: path.into(),
        blake3,
        edition: edition.map(|edition| edition.name.to_owned()),
        feature_columns: feature_columns().map(str::to_owned).collect(),
    };
    Ok((tokenizer, inspection))
}

pub fn run_inspect(
    selection: &DictionarySelection,
    mode: OutputMode,
) -> Result<CommandOutcome, CliError> {
    require_text_or_json(mode, "dictionary inspect")?;
    let (_, inspection) = open_dictionary(selection)?;
    let mut writer = io::stdout().lock();
    if mode == OutputMode::Jsonl {
        write_jsonl(
            &mut writer,
            &DictionaryCatalogEnvelope::new(DictionaryCatalogEvent::Inspection(inspection)),
        )?;
    } else {
        writeln!(
            writer,
            "{} ({} bytes on disk)",
            SafeText::from_untrusted(&inspection.path),
            inspection.bytes_on_disk
        )
        .map_err(CliError::stdout)?;
        if let Some(edition) = inspection.edition {
            writeln!(writer, "UniDic edition {edition}").map_err(CliError::stdout)?;
        }
        writeln!(writer, "BLAKE3 {}", inspection.blake3).map_err(CliError::stdout)?;
        writeln!(
            writer,
            "UniDic fields {}",
            inspection.feature_columns.join(", ")
        )
        .map_err(CliError::stdout)?;
    }
    writer.flush().map_err(CliError::stdout)?;
    Ok(CommandOutcome::Success)
}

fn matches_entry(entry: LexEntry<'_>, args: &DictionarySearchArgs) -> bool {
    let matches = |value: &str| match args.comparison {
        SearchMatch::Exact => value == args.query,
        SearchMatch::Prefix => value.starts_with(&args.query),
        SearchMatch::Contains => value.contains(&args.query),
    };
    let column = match args.field {
        SearchField::Surface => return matches(entry.surface()),
        SearchField::Lemma => TokenAttributeIndex::Lemma as usize,
        SearchField::Reading => TokenAttributeIndex::LForm as usize,
        SearchField::Pronunciation => TokenAttributeIndex::Pron as usize,
    };
    let mut matched = false;
    visit_unidic_fields(entry.feature(), column + 1, |index, value| {
        if index == column {
            matched = matches(value);
        }
    });
    matched
}

fn search_entry(entry: LexEntry<'_>, columns: &[String], lexicon: Lexicon) -> SearchEntry {
    let mut features = std::collections::BTreeMap::new();
    visit_unidic_fields(entry.feature(), columns.len(), |index, value| {
        features.insert(columns[index].clone(), value.to_owned());
    });
    SearchEntry {
        surface: entry.surface().to_owned(),
        lexicon,
        word_id: entry.word_idx().word_id,
        features,
        corpus_query: None,
        matches_token_lemmaid: None,
    }
}

pub fn run_search(
    args: &DictionarySearchArgs,
    terminal: &TerminalArbiter,
    mode: OutputMode,
) -> Result<CommandOutcome, CliError> {
    require_text_or_json(mode, "dictionary search")?;
    let corpus = args.corpus.as_deref().map(corpus_artifact).transpose()?;
    let (tokenizer, inspection) = match &corpus {
        Some((_, artifact)) => dictionary_for_artifact(&args.selection, artifact)?,
        None => open_dictionary(&args.selection)?,
    };
    let link = corpus
        .map(|(path, artifact)| {
            let schema = artifact.token_schema()?;
            if !schema.keys().iter().any(|key| key.as_str() == "surface")
                && !schema
                    .keys()
                    .iter()
                    .any(|key| key.as_str() == "unidic.lemmaid")
            {
                return Err(CliError::InvalidArgs(
                    "the corpus stores neither surface nor unidic.lemmaid".into(),
                ));
            }
            Ok::<_, CliError>((path, schema))
        })
        .transpose()?;
    publish_entries(
        &tokenizer,
        SearchRun {
            dictionary: inspection,
            query: args.query.clone(),
            field: args.field,
            comparison: args.comparison,
            limit: args.limit.resolve(),
            corpus_token: None,
        },
        terminal,
        mode,
        |entry| matches_entry(entry, args),
        |entry| {
            if let Some((artifact, schema)) = &link {
                let lemmaid = feature(&entry.features, "lemmaid");
                let has_key = |name| schema.keys().iter().any(|key| key.as_str() == name);
                let selector = lemmaid
                    .filter(|_| has_key("unidic.lemmaid"))
                    .map(|id| ("unidic.lemmaid", id))
                    .or_else(|| has_key("surface").then_some(("surface", entry.surface.as_str())));
                if let Some((attribute, value)) = selector {
                    entry.corpus_query = Some(DictionaryCorpusQuery {
                        artifact: artifact.clone(),
                        pattern: format!("[{attribute}={}].", pattern_literal(value)),
                        attribute: attribute.into(),
                    });
                }
            }
        },
    )
}

pub fn run_candidates(
    args: &DictionaryCandidatesArgs,
    terminal: &TerminalArbiter,
    mode: OutputMode,
) -> Result<CommandOutcome, CliError> {
    require_text_or_json(mode, "dictionary candidates")?;
    let (path, artifact) = corpus_artifact(&args.corpus)?;
    let (tokenizer, inspection) = dictionary_for_artifact(&args.selection, &artifact)?;
    let key = |name| AttributeKey::new(name).map_err(|error| CliError::Parse(error.to_string()));
    let surface = key("surface")?;
    let text = key("text")?;
    let lemmaid = key("unidic.lemmaid")?;
    let available = artifact.token_schema()?;
    let keys = [&surface, &text, &lemmaid]
        .into_iter()
        .filter(|key| available.keys().contains(key))
        .cloned()
        .collect::<Vec<_>>();
    let words = artifact
        .token_reader()?
        .sentence_projection_bounded(args.sentence, &keys, 16 * 1024 * 1024)?
        .ok_or_else(|| {
            CliError::Corpus("the selected sentence exceeds the 16 MiB projection limit".into())
        })?;
    let observed = words
        .scalar_key(args.token, &surface)
        .or_else(|| words.scalar_key(args.token, &text))
        .ok_or_else(|| {
            CliError::InvalidArgs("the selected token has no recorded surface".into())
        })?;
    let lemmaid = words.scalar_key(args.token, &lemmaid);
    let folded = text_key(observed);
    publish_entries(
        &tokenizer,
        SearchRun {
            dictionary: inspection,
            query: observed.into(),
            field: SearchField::Surface,
            comparison: SearchMatch::Exact,
            limit: args.limit.resolve(),
            corpus_token: Some(DictionaryCorpusToken {
                artifact: path,
                analysis: artifact.analysis_identity().to_string(),
                corpus_sentence_ordinal: args.sentence,
                token_index: args.token,
                surface: observed.into(),
                lemmaid: lemmaid.map(str::to_owned),
            }),
        },
        terminal,
        mode,
        |entry| entry.surface() == observed || text_key(entry.surface()) == folded,
        |entry| {
            entry.matches_token_lemmaid = lemmaid
                .zip(feature(&entry.features, "lemmaid"))
                .map(|(observed, candidate)| observed == candidate)
        },
    )
}

fn corpus_artifact(path: &Path) -> Result<(PathBuf, CorpusArtifact), CliError> {
    let path = std::path::absolute(super::corpus::inspect_path(path)?).map_err(CliError::Io)?;
    let artifact = CorpusArtifact::open(&path)?;
    if artifact.analyzer().family != "vibrato" {
        return Err(CliError::InvalidArgs(
            "dictionary navigation requires a Vibrato corpus".into(),
        ));
    }
    Ok((path, artifact))
}

fn dictionary_for_artifact(
    selection: &DictionarySelection,
    artifact: &CorpusArtifact,
) -> Result<(Tokenizer, InspectionData), CliError> {
    let expected = artifact.dictionary_fingerprint()?.to_string();
    let installed = if selection.name.is_none() && selection.dictionary.dict_path.is_none() {
        DICTIONARIES
            .iter()
            .find(|edition| edition.blake3 == expected)
            .and_then(|edition| install_directory().map(|path| path.join(edition.file_name)))
            .filter(|path| path.is_file())
    } else {
        None
    };
    let opened = match installed {
        Some(path) => read_dictionary(&path),
        None => open_dictionary(selection),
    }
    .map_err(|error| {
        CliError::Dictionary(format!("cannot open corpus dictionary {expected}: {error}"))
    })?;
    if opened.1.blake3 != expected {
        return Err(CliError::InvalidArgs(format!(
            "corpus dictionary digest {expected} differs from selected dictionary {}. Supply the matching file with --dict-path.",
            opened.1.blake3,
        )));
    }
    Ok(opened)
}

fn feature<'a>(
    fields: &'a std::collections::BTreeMap<String, String>,
    key: &str,
) -> Option<&'a str> {
    fields
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty() && *value != "*")
}

fn pattern_literal(value: &str) -> String {
    let mut literal = String::new();
    for character in value.chars() {
        if character.is_alphanumeric() || u32::from(character) > 0xffff {
            literal.push(character);
        } else {
            use std::fmt::Write as _;
            let _ = write!(literal, r"\u{:04x}", u32::from(character));
        }
    }
    literal
}

fn publish_entries(
    tokenizer: &Tokenizer,
    run: SearchRun,
    terminal: &TerminalArbiter,
    mode: OutputMode,
    matches: impl Fn(LexEntry<'_>) -> bool,
    decorate: impl Fn(&mut SearchEntry),
) -> Result<CommandOutcome, CliError> {
    let limit = run.limit;
    let columns = run.dictionary.feature_columns.clone();
    let mut writer = BufWriter::with_capacity(64 * 1024, io::stdout().lock());
    if mode == OutputMode::Jsonl {
        write_jsonl(
            &mut writer,
            &DictionarySearchEnvelope::new(DictionarySearchEvent::Run(run)),
        )?;
    }
    let lexicons = std::iter::once((Lexicon::System, tokenizer.system_lexicon())).chain(
        tokenizer
            .user_lexicon()
            .map(|lexicon| (Lexicon::User, lexicon)),
    );
    let mut complete = SearchComplete {
        returned: 0,
        limited: false,
    };
    'lexicons: for (kind, lexicon) in lexicons {
        if terminal.cancellation().is_cancelled() {
            return Ok(CommandOutcome::Cancelled);
        }
        let entries = lexicon
            .entries()
            .map_err(|error| CliError::Dictionary(error.to_string()))?;
        for entry in entries.iter() {
            if terminal.cancellation().is_cancelled() {
                return Ok(CommandOutcome::Cancelled);
            }
            if !matches(entry) {
                continue;
            }
            if Some(complete.returned) == limit {
                complete.limited = true;
                break 'lexicons;
            }
            let mut entry = search_entry(entry, &columns, kind);
            decorate(&mut entry);
            if mode == OutputMode::Jsonl {
                write_jsonl(
                    &mut writer,
                    &DictionarySearchEnvelope::new(DictionarySearchEvent::Entry(entry)),
                )?;
            } else {
                write_entry(&mut writer, &entry).map_err(CliError::stdout)?;
                if let Some(query) = &entry.corpus_query {
                    let quote = lingrep_cli_common::quote_posix;
                    writeln!(
                        writer,
                        "  {}: ling matches --corpus {} --pattern {}",
                        query.attribute,
                        SafeText::from_untrusted(&quote(&query.artifact.display().to_string())),
                        SafeText::from_untrusted(&quote(&query.pattern)),
                    )
                    .map_err(CliError::stdout)?;
                }
                if let Some(matches) = entry.matches_token_lemmaid {
                    writeln!(
                        writer,
                        "  recorded lemma ID: {}",
                        if matches { "matches" } else { "differs" }
                    )
                    .map_err(CliError::stdout)?;
                }
            }
            complete.returned += 1;
        }
    }
    if mode == OutputMode::Jsonl {
        write_jsonl(
            &mut writer,
            &DictionarySearchEnvelope::new(DictionarySearchEvent::Complete(complete)),
        )?;
    } else if complete.limited {
        writeln!(
            writer,
            "Showing {} entries. Pass --limit all to see more.",
            complete.returned
        )
        .map_err(CliError::stdout)?;
    } else if complete.returned == 0 {
        writeln!(writer, "No entries found.").map_err(CliError::stdout)?;
    }
    writer.flush().map_err(CliError::stdout)?;
    Ok(CommandOutcome::Success)
}

fn write_entry(writer: &mut impl Write, entry: &SearchEntry) -> io::Result<()> {
    let lexicon = match entry.lexicon {
        Lexicon::System => "system",
        Lexicon::User => "user",
    };
    write!(
        writer,
        "{}  {}:{}",
        SafeText::from_untrusted(&entry.surface),
        lexicon,
        entry.word_id
    )?;
    for label in [
        "lemma", "lform", "pron", "pos1", "pos2", "pos3", "pos4", "ctype", "cform",
    ] {
        if let Some(value) = entry
            .features
            .get(label)
            .filter(|value| !value.is_empty() && value.as_str() != "*")
        {
            write!(writer, "  {label}={}", SafeText::from_untrusted(value))?;
        }
    }
    writeln!(writer)
}

pub fn run_install(
    args: &DictionaryInstallArgs,
    mode: OutputMode,
) -> Result<CommandOutcome, CliError> {
    if mode == OutputMode::Tsv {
        return Err(CliError::UnsupportedOutput {
            command: "dictionary install",
            output: "tsv",
        });
    }
    let dictionary = args.name.0;
    let directory = install_directory().ok_or_else(|| {
        CliError::Dictionary(format!(
            "neither XDG_DATA_HOME nor HOME is set, so there is no install directory; {MISSING_DICTIONARY_HINT}"
        ))
    })?;
    let installed = install(dictionary, &directory, &args.download_base)?;
    let data = InstalledData {
        name: dictionary.name.into(),
        path: installed.path.display().to_string(),
        bytes: installed.bytes,
        blake3: dictionary.blake3.into(),
        license: dictionary.license.into(),
        already_present: installed.already_present,
        default: dictionary == DEFAULT,
    };
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    if mode == OutputMode::Jsonl {
        write_jsonl(&mut writer, &DictionaryEnvelope::new(data)).map_err(CliError::from)?;
    } else {
        write_human(&mut writer, &data).map_err(CliError::stdout)?;
    }
    Ok(CommandOutcome::Success)
}

fn write_human<W: Write>(writer: &mut W, data: &InstalledData) -> io::Result<()> {
    let state = if data.already_present {
        "already installed"
    } else {
        "installed"
    };
    let path = SafeText::from_untrusted(&data.path);
    writeln!(writer, "{state} {path} ({} bytes)", data.bytes)?;
    writeln!(
        writer,
        "license: {}",
        SafeText::from_untrusted(&data.license)
    )?;
    if data.default {
        writeln!(
            writer,
            "ling uses this dictionary when neither --dict-path nor LINGREP_DICTIONARY_PATH names one"
        )
    } else {
        writeln!(writer, "use it with --dict-path {path}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_human_sanitizes_untrusted_path_and_license() {
        for is_default in [true, false] {
            let data = InstalledData {
                name: "cwj".into(),
                path: "/tmp/evil\u{1b}[2J\u{202e}/unidic.dic".into(),
                bytes: 42,
                blake3: "deadbeef".into(),
                license: "GPL\u{0085}v3".into(),
                already_present: false,
                default: is_default,
            };
            let mut buffer = Vec::new();
            write_human(&mut buffer, &data).unwrap();
            let rendered = String::from_utf8(buffer).unwrap();
            assert!(!rendered.contains('\u{1b}'), "{rendered:?}");
            assert!(!rendered.contains('\u{202e}'), "{rendered:?}");
            assert!(!rendered.contains('\u{0085}'), "{rendered:?}");
            assert!(rendered.contains("\\u{001b}[2J\\u{202e}"), "{rendered:?}");
            assert!(rendered.contains("GPL\\u{0085}v3"), "{rendered:?}");
        }
    }
}
