use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Instant;

use lingrep_cli_common::protocol::question::{CorpusReference, Question};
use lingrep_cli_common::protocol::{QueryStreamValidator, parse_query_record};
use lingrep_corpus::{CorpusArtifact, StagingDirectory};
use serde::{Deserialize, Serialize};

use super::{CommandOutcome, matches};
use crate::cli::{Cli, ExecutionCliConfig, MatchesArgs, SummarizeArgs};
use crate::error::CliError;
use crate::presentation::{OutputMode, resolve_summary_top};
use crate::protocol::query::{
    Coverage, DefinitionData, QueryComplete, QueryEvent, QueryMode, QueryRun, RunCorpus,
    Termination,
};
use crate::summary::{AggregationGroup, SpillLayout, SummaryAggregator, SummaryPartition};
use crate::terminal::TerminalArbiter;

const SCHEMA: &str = "lingrep.match-set/v1";
const RECORDS: &str = "matches.jsonl";
const GROUPS: &str = "groups.jsonl";
const QUESTION: &str = "question.json";
const MANIFEST: &str = "manifest.json";
const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    artifact: String,
    question_blake3: String,
    matches_blake3: String,
    groups_blake3: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct MatchGrouping {
    pub sequence: u64,
    pub group: Option<AggregationGroup>,
}

pub(super) struct Scanned {
    pub run: Box<QueryRun>,
    pub definitions: Vec<DefinitionData>,
    pub complete: QueryComplete,
    matches_blake3: String,
    groups_blake3: String,
}

fn invalid(message: impl Into<String>) -> CliError {
    CliError::InvalidArgs(message.into())
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(super) fn save(
    destination: &Path,
    mut question: Question,
    cli: &Cli,
    args: &MatchesArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
) -> Result<CommandOutcome, CliError> {
    if fs::symlink_metadata(destination).is_ok() {
        return Err(invalid(format!(
            "a match set already exists at {}",
            destination.display()
        )));
    }
    let corpus = prepared_path(
        &args.input,
        &args.cache,
        config,
        terminal,
        OutputMode::Jsonl,
    )?;
    let artifact = CorpusArtifact::open(&corpus)?;
    let identity = artifact.recorded_identity();
    let artifact_digest = identity.digest();
    let staging = StagingDirectory::create_beside(destination)?
        .ok_or_else(|| invalid("the match set destination needs a file name"))?;
    {
        let mut records = BufWriter::new(File::create(staging.join(RECORDS))?);
        let mut groups = BufWriter::new(File::create(staging.join(GROUPS))?);
        let outcome = matches::run_with_writers(
            args,
            config,
            terminal,
            OutputMode::Jsonl,
            cli.color,
            Some(matches::MatchSetWriters {
                records: &mut records,
                groups: &mut groups,
            }),
        )?;
        if !matches!(outcome, CommandOutcome::Success) {
            return Ok(outcome);
        }
        records.flush()?;
        records.get_ref().sync_all()?;
        groups.flush()?;
        groups.get_ref().sync_all()?;
    }

    let Some(scanned) = scan(staging.path(), terminal, |_, _| Ok(()))? else {
        return Ok(CommandOutcome::Cancelled);
    };
    check_artifact(
        &scanned,
        &identity.source_identity,
        &identity.analysis_identity,
    )?;
    let name = question
        .corpus
        .as_ref()
        .map(|selected| selected.name.clone())
        .or_else(|| {
            corpus
                .file_stem()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        })
        .ok_or_else(|| invalid("the saved corpus needs a UTF-8 name"))?;
    question.corpus = Some(CorpusReference {
        name,
        analysis: Some(identity.analysis_identity),
        document: question.corpus.and_then(|selected| selected.document),
    });
    question.vectors_blake3 = scanned
        .run
        .word_vectors
        .as_ref()
        .map(|table| table.blake3.clone());
    let recipe = serde_json::to_vec_pretty(&question).map_err(io::Error::other)?;
    write_synced(&staging.join(QUESTION), &recipe)?;
    let manifest = Manifest {
        schema: SCHEMA.to_owned(),
        artifact: artifact_digest,
        question_blake3: blake3::hash(&recipe).to_hex().to_string(),
        matches_blake3: scanned.matches_blake3,
        groups_blake3: scanned.groups_blake3,
    };
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(io::Error::other)?;
    write_synced(&staging.join(MANIFEST), &bytes)?;
    publish(staging, destination, terminal)
}

fn publish(
    mut staging: StagingDirectory,
    destination: &Path,
    terminal: &TerminalArbiter,
) -> Result<CommandOutcome, CliError> {
    let committed = staging
        .publish_guarded(
            destination,
            || !terminal.cancellation().is_cancelled(),
            || terminal.try_claim_completion(),
        )
        .map_err(io::Error::other)?;
    Ok(if committed {
        CommandOutcome::Success
    } else {
        CommandOutcome::Cancelled
    })
}

fn prepared_path(
    input: &crate::cli::QueryInputArgs,
    cache: &crate::cli::CacheArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<PathBuf, CliError> {
    crate::corpus_mode::resolve(input, cache, &input.markdown, config, terminal, output)?
        .corpus
        .ok_or_else(|| invalid("a match set requires a prepared corpus"))
}

fn read_record(reader: &mut impl BufRead, buffer: &mut Vec<u8>) -> Result<bool, CliError> {
    buffer.clear();
    let bytes = reader
        .take(MAX_RECORD_BYTES as u64 + 1)
        .read_until(b'\n', buffer)?;
    if bytes > MAX_RECORD_BYTES {
        return Err(invalid("a match set record exceeds 64 MiB"));
    }
    Ok(bytes != 0)
}

fn read_small(path: &Path) -> Result<Vec<u8>, CliError> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_RECORD_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(invalid("a match set header exceeds 64 MiB"));
    }
    Ok(bytes)
}

fn scan(
    path: &Path,
    terminal: &TerminalArbiter,
    mut group: impl FnMut(u64, MatchGrouping) -> Result<(), CliError>,
) -> Result<Option<Scanned>, CliError> {
    let mut records = BufReader::new(File::open(path.join(RECORDS))?);
    let mut groups = BufReader::new(File::open(path.join(GROUPS))?);
    let mut match_hash = blake3::Hasher::new();
    let mut group_hash = blake3::Hasher::new();
    let mut match_bytes = Vec::new();
    let mut group_bytes = Vec::new();
    let mut validator = QueryStreamValidator::default();
    let mut run = None;
    let mut complete = None;
    let mut definitions = Vec::new();
    let mut patterns = BTreeMap::new();
    let mut header_bytes = 0usize;
    let mut emitted = 0;
    let mut line = 0;
    while read_record(&mut records, &mut match_bytes)? {
        if terminal.cancellation().is_cancelled() {
            return Ok(None);
        }
        line += 1;
        match_hash.update(&match_bytes);
        let envelope = parse_query_record(&match_bytes, line)
            .map_err(|error| invalid(error.to_string()))?
            .ok_or_else(|| invalid("the match set contains a blank record"))?;
        validator
            .push(&envelope)
            .map_err(|error| invalid(error.to_string()))?;
        match envelope.event {
            QueryEvent::Run(header) if header.mode == QueryMode::Matches => run = Some(header),
            QueryEvent::Definition(definition) => {
                header_bytes = header_bytes.saturating_add(match_bytes.len());
                if header_bytes > MAX_RECORD_BYTES
                    || definition.catalog_ordinal != definitions.len() as u64
                {
                    return Err(invalid(
                        "the match set definition header exceeds its budget or is out of order",
                    ));
                }
                let name = definition
                    .metadata
                    .get("output_name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(&definition.name);
                patterns
                    .entry(name.to_owned())
                    .or_insert(definition.catalog_ordinal);
                definitions.push(definition);
            }
            QueryEvent::Match(record) => {
                let pattern = patterns
                    .get(&record.pattern)
                    .ok_or_else(|| invalid("a stored match names an unknown definition"))?;
                if record.sequence != emitted || !read_record(&mut groups, &mut group_bytes)? {
                    return Err(invalid("match set records are missing or out of sequence"));
                }
                group_hash.update(&group_bytes);
                let grouping: MatchGrouping =
                    serde_json::from_slice(&group_bytes).map_err(io::Error::other)?;
                if grouping.sequence != emitted {
                    return Err(invalid("match set grouping records are out of sequence"));
                }
                group(*pattern, grouping)?;
                emitted += 1;
            }
            QueryEvent::Complete(footer) => complete = Some(footer),
            _ => return Err(invalid("the match set requires a matches stream")),
        }
    }
    validator
        .finish()
        .map_err(|error| invalid(error.to_string()))?;
    let run = run.ok_or_else(|| invalid("the match set is missing its run record"))?;
    let complete =
        complete.ok_or_else(|| invalid("the match set is missing its completion record"))?;
    if run.definition_count != definitions.len() as u64
        || run.sample.is_some()
        || run.sentence_exclusions.is_some()
        || complete.coverage != Coverage::Full
        || complete.termination != Termination::Eof
        || complete.retained_matches.is_some()
        || complete.counters.records_emitted != emitted
        || read_record(&mut groups, &mut group_bytes)?
    {
        return Err(invalid(
            "the match set does not contain complete, unsampled results",
        ));
    }
    Ok(Some(Scanned {
        run,
        definitions,
        complete,
        matches_blake3: match_hash.finalize().to_hex().to_string(),
        groups_blake3: group_hash.finalize().to_hex().to_string(),
    }))
}

fn check_artifact(scanned: &Scanned, source: &str, analysis: &str) -> Result<(), CliError> {
    match &scanned.run.corpus {
        RunCorpus::Prepared {
            source_identity,
            analysis_identity,
        } if source_identity == source && analysis_identity == analysis => Ok(()),
        _ => Err(invalid(
            "the match set was produced from a different prepared artifact",
        )),
    }
}

pub(super) fn summarize(
    path: &Path,
    args: &SummarizeArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    let started = Instant::now();
    let corpus = prepared_path(&args.input, &args.cache, config, terminal, output)?;
    let identity = CorpusArtifact::open(&corpus)?.recorded_identity();
    let manifest: Manifest =
        serde_json::from_slice(&read_small(&path.join(MANIFEST))?).map_err(io::Error::other)?;
    if manifest.schema != SCHEMA || manifest.artifact != identity.digest() {
        return Err(invalid(
            "the match set schema or prepared artifact identity does not match",
        ));
    }
    let recipe = read_small(&path.join(QUESTION))?;
    if blake3::hash(&recipe).to_hex().as_str() != manifest.question_blake3 {
        return Err(invalid("the match set question digest does not match"));
    }
    let mut aggregation =
        SummaryAggregator::new(config.max_temp_bytes, SpillLayout::new(config.workers))
            .map_err(CliError::Aggregation)?;
    let mut unkeyed = 0;
    let Some(mut scanned) = scan(path, terminal, |pattern, grouping| {
        if let Some(group) = grouping.group {
            aggregation
                .add(SummaryPartition::pattern(pattern), group.as_input())
                .map_err(CliError::Aggregation)?;
        } else {
            unkeyed += 1;
        }
        Ok(())
    })?
    else {
        return Ok(CommandOutcome::Cancelled);
    };
    check_artifact(
        &scanned,
        &identity.source_identity,
        &identity.analysis_identity,
    )?;
    if scanned.matches_blake3 != manifest.matches_blake3
        || scanned.groups_blake3 != manifest.groups_blake3
    {
        return Err(invalid("the match set contents do not match its manifest"));
    }
    let rows = aggregation.finalize().map_err(CliError::Aggregation)?;
    if !terminal.try_claim_completion() {
        return Ok(CommandOutcome::Cancelled);
    }
    scanned.complete.counters.records_unkeyed = unkeyed;
    scanned.complete.elapsed_millis = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
    super::summarize::publish_match_set(
        scanned,
        rows,
        resolve_summary_top(output, args.top),
        output,
        config,
    )?;
    Ok(CommandOutcome::Success)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn cancellation_discards_staged_match_set() {
        let scratch = tempfile::tempdir().unwrap();
        let destination = scratch.path().join("saved.lingmatches");
        let staging = StagingDirectory::create_beside(&destination)
            .unwrap()
            .unwrap();
        let staging_path = staging.path().to_owned();
        write_synced(&staging.join(MANIFEST), b"sealed").unwrap();
        let terminal = TerminalArbiter::new();
        assert!(terminal.try_cancel(2));
        assert!(matches!(
            publish(staging, &destination, &terminal).unwrap(),
            CommandOutcome::Cancelled
        ));
        assert!(!destination.exists());
        assert!(!staging_path.exists());
    }
}
