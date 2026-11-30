use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lingrep_core::execution::{
    CancellationFlag, ExecutionBatch, ExecutionError, ExecutionLimits, SentenceAdmission,
    SentenceBatchSource,
};
use lingrep_core::spill::{SortedRunCounts, SpillPolicy, TempBudget};
use lingrep_core::token_match::{
    AttributeKey, AttributeKind, AttributeOrdinal, AttributeValueRef, BoundToken,
};
use roaring::{RoaringBitmap, RoaringTreemap};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::publication::StagingDirectory;
use crate::{CorpusArtifact, CorpusError, PublicationError};

pub mod significance;

pub const SCHEMA: &str = "lingrep.mine/v1";
pub const MAX_WIDTH: u8 = 5;
const UNIT_COUNTS: &str = "unit_counts.jsonl";
const PATTERNS: &str = "patterns.jsonl";
const BITMAPS: &str = "support.roaring";
const UNITS: &str = "units.u32le";
const MANIFEST: &str = "manifest.json";

pub struct MiningRequest<'a> {
    pub destination: &'a Path,
    pub attribute: AttributeKey,
    pub max_width: u8,
    pub min_support: u64,
    pub unit_map: Option<&'a Path>,
    pub bitmaps: bool,
    pub exclusions: Option<Arc<RoaringTreemap>>,
    pub max_temp_bytes: u64,
}

pub struct MiningCorpus<'a> {
    pub artifact: &'a CorpusArtifact,
    pub unit_map: Option<&'a Path>,
    pub exclusions: Option<Arc<RoaringTreemap>>,
}

pub struct LexicalProjection<'a> {
    pub attribute: AttributeKey,
    pub by: Option<AttributeKey>,
    pub values: &'a Path,
}

pub struct PooledMiningRequest<'a> {
    pub lexical: Option<LexicalProjection<'a>>,
    pub sequences: Option<&'a Path>,
    pub destination: &'a Path,
    pub attribute: AttributeKey,
    pub max_width: u8,
    pub min_support: u64,
    pub bitmaps: bool,
    pub include_units: Option<&'a Path>,
    pub max_temp_bytes: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum MiningError {
    #[error("{0}")]
    Argument(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("cannot read '{path}': {source}")]
    Input {
        path: std::path::PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Corpus(#[from] CorpusError),
    #[error(transparent)]
    Execution(#[from] ExecutionError),
    #[error(transparent)]
    Publication(#[from] PublicationError),
}

#[derive(Serialize, JsonSchema)]
pub struct MiningEnvelope {
    schema: &'static str,
    #[serde(flatten)]
    event: MiningEvent,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum MiningEvent {
    Bundle(MiningManifest),
}

#[derive(Serialize, JsonSchema)]
struct MiningManifest {
    source_identity: String,
    analysis_identity: String,
    artifact_identity: String,
    token_schema_identity: String,
    selection_identity: String,
    #[serde(flatten)]
    selection: Selection,
    components: BTreeMap<&'static str, Component>,
    sentences: u64,
    tokens: u64,
    patterns: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit_count_rows: Option<u64>,
    peak_temp_bytes: u64,
    spill: MiningSpill,
}

#[derive(Serialize, JsonSchema)]
struct Selection {
    attribute: String,
    value_encoding: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    lexical_projection: Option<LexicalSelection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sequence_list: Option<InputList>,
    scope: &'static str,
    max_width: u8,
    min_support: u64,
    unit_count: u32,
    unit_mode: UnitMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit_mapping_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sentence_exclusions: Option<ExcludedSentences>,
    #[serde(skip_serializing_if = "Option::is_none")]
    corpora: Option<Vec<MiningCorpusSelection>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    included_units: Option<InputList>,
}

#[derive(Serialize, JsonSchema)]
struct LexicalSelection {
    attribute: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    values: InputList,
}

#[derive(Serialize, JsonSchema)]
struct MiningCorpusSelection {
    source_identity: String,
    analysis_identity: String,
    artifact_identity: String,
    token_schema_identity: String,
    first_document: u32,
    document_count: u32,
    first_unit: u32,
    unit_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    sentence_exclusions: Option<ExcludedSentences>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct InputList {
    count: u64,
    digest: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum UnitMode {
    Document,
    Mapped,
}

#[derive(Serialize, JsonSchema)]
struct ExcludedSentences {
    count: u64,
    digest: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct Component {
    bytes: u64,
    blake3: String,
}

#[derive(Serialize, JsonSchema)]
struct MiningSpill {
    runs_created: u64,
    merge_count: u64,
    peak_pending_keys: usize,
    initial_bytes_written: u64,
    total_bytes_written: u64,
    records_written: u64,
    records_read: u64,
}

#[derive(Serialize)]
struct Pattern<'a> {
    values: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lexical_mask: Option<u8>,
    occurrences: u64,
    support: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    bitmap: Option<BitmapReference>,
}

#[derive(Serialize, Deserialize)]
struct BitmapReference {
    offset: u64,
    bytes: usize,
}

pub struct StagedMining {
    staging: StagingDirectory,
    destination: PathBuf,
    manifest: MiningEnvelope,
}

impl StagedMining {
    pub fn publish(mut self) -> Result<MiningEnvelope, MiningError> {
        self.staging.publish(&self.destination)?;
        Ok(self.manifest)
    }
}

impl MiningEnvelope {
    #[must_use]
    pub fn pattern_count(&self) -> u64 {
        let MiningEvent::Bundle(manifest) = &self.event;
        manifest.patterns
    }

    #[must_use]
    pub fn unit_count(&self) -> u32 {
        let MiningEvent::Bundle(manifest) = &self.event;
        manifest.selection.unit_count
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct Symbol {
    value: Arc<str>,
    lexical: bool,
}

type Sequence = Vec<Symbol>;

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
enum SequenceKey {
    Discovered(Sequence),
    Selected(u64),
}

type Counts = SortedRunCounts<(SequenceKey, u32)>;

#[derive(Serialize)]
struct UnitCount {
    sequence_id: u64,
    unit: u32,
    count: u64,
}

#[derive(Deserialize)]
struct RequestedSequence {
    values: Vec<Arc<str>>,
    lexical_mask: Option<u8>,
}

pub fn stage_mining(
    artifact: &CorpusArtifact,
    request: MiningRequest<'_>,
    pool: Arc<rayon::ThreadPool>,
    cancellation: &CancellationFlag,
) -> Result<StagedMining, MiningError> {
    stage_mining_corpora(
        &[MiningCorpus {
            artifact,
            unit_map: request.unit_map,
            exclusions: request.exclusions,
        }],
        PooledMiningRequest {
            lexical: None,
            sequences: None,
            destination: request.destination,
            attribute: request.attribute,
            max_width: request.max_width,
            min_support: request.min_support,
            bitmaps: request.bitmaps,
            include_units: None,
            max_temp_bytes: request.max_temp_bytes,
        },
        pool,
        cancellation,
    )
}

pub fn stage_mining_corpora(
    corpora: &[MiningCorpus<'_>],
    request: PooledMiningRequest<'_>,
    pool: Arc<rayon::ThreadPool>,
    cancellation: &CancellationFlag,
) -> Result<StagedMining, MiningError> {
    if !(1..=MAX_WIDTH).contains(&request.max_width) || request.min_support == 0 {
        return Err(MiningError::Argument(
            "expected a width from 1 to 5 and positive minimum support".into(),
        ));
    }
    let Some(first) = corpora.first() else {
        return Err(MiningError::Argument(
            "expected at least one prepared corpus".into(),
        ));
    };
    let mapped = first.unit_map.is_some();
    if corpora
        .iter()
        .any(|input| input.unit_map.is_some() != mapped)
    {
        return Err(MiningError::Argument(
            "supply a unit map for every corpus or omit all maps".into(),
        ));
    }
    if request.sequences.is_some() && (request.bitmaps || request.min_support != 1) {
        return Err(MiningError::Argument(
            "fixed sequences produce per-unit counts and require minimum support 1 with bitmaps disabled".into(),
        ));
    }
    let lexical = request
        .lexical
        .as_ref()
        .map(|lexical| {
            let (values, input) = if lexical.by.is_some() {
                let mut pairs = HashMap::<String, HashSet<String>>::new();
                let input = read_input_list(lexical.values, cancellation, |_, row| {
                    let [qualifier, value] = serde_json::from_slice::<[String; 2]>(row)?;
                    pairs.entry(qualifier).or_default().insert(value);
                    Ok(())
                })?;
                (LexicalValues::Pairs(pairs), input)
            } else {
                let mut strings = HashSet::new();
                let input = read_input_list(lexical.values, cancellation, |_, row| {
                    strings.insert(serde_json::from_slice::<String>(row)?);
                    Ok(())
                })?;
                (LexicalValues::Strings(strings), input)
            };
            Ok::<_, MiningError>((
                values,
                LexicalSelection {
                    attribute: lexical.attribute.to_string(),
                    by: lexical.by.as_ref().map(ToString::to_string),
                    values: input,
                },
            ))
        })
        .transpose()?;
    let mixed = lexical.is_some();
    let selected = request.sequences.map(|path| {
        let mut sequences = HashMap::new();
        let input = read_input_list(path, cancellation, |id, row| {
            let sequence: RequestedSequence = serde_json::from_slice(row)?;
            if !(1..=usize::from(request.max_width)).contains(&sequence.values.len())
                || sequence.lexical_mask.is_some() != mixed
                || usize::from(sequence.lexical_mask.unwrap_or(0)) >= 1 << sequence.values.len()
            {
                return Err(io::Error::other(
                    "expected a nonempty sequence within --max-width and a valid lexical_mask only for mixed projection",
                ));
            }
            let mask = sequence.lexical_mask.unwrap_or(0);
            let key = sequence.values.into_iter().enumerate().map(|(position, value)| Symbol {
                value,
                lexical: mask & (1 << position) != 0,
            }).collect::<Sequence>();
            if sequences.insert(key, id).is_some() {
                return Err(io::Error::other("duplicate projected sequence"));
            }
            Ok(())
        })?;
        Ok::<_, MiningError>((sequences, input))
    }).transpose()?;
    let (lexical_values, lexical_selection) = lexical.map_or((None, None), |(values, report)| {
        (Some(values), Some(report))
    });
    let (selected_sequences, sequence_list) =
        selected.map_or((None, None), |(keys, report)| (Some(keys), Some(report)));
    let keys = std::iter::once(&request.attribute)
        .chain(request.lexical.as_ref().map(|lexical| &lexical.attribute))
        .chain(
            request
                .lexical
                .as_ref()
                .and_then(|lexical| lexical.by.as_ref()),
        )
        .cloned()
        .collect::<Vec<_>>();
    let projections = corpora
        .iter()
        .map(|input| {
            let schema = input.artifact.token_schema()?;
            for key in &keys {
                if schema.kind_for_key(key) != Some(AttributeKind::Scalar) {
                    return Err(MiningError::Argument(format!(
                        "attribute {key} must be a scalar in prepared corpus {}",
                        input.artifact.root.display()
                    )));
                }
            }
            let projection = schema
                .bind_projection(keys.iter().cloned())
                .map_err(|error| MiningError::Argument(error.to_string()))?;
            let ordinals = keys
                .iter()
                .map(|key| {
                    projection.ordinal_for_key(key).ok_or_else(|| {
                        MiningError::Argument(
                            "selected attribute is absent from the projection".into(),
                        )
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok((projection, ordinals))
        })
        .collect::<Result<Vec<_>, MiningError>>()?;
    match fs::symlink_metadata(request.destination) {
        Ok(_) => {
            return Err(MiningError::Argument(format!(
                "output already exists: {}",
                request.destination.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let staging = StagingDirectory::create_beside(request.destination)?
        .ok_or_else(|| MiningError::Argument("output must name a new directory".into()))?;
    let mut components = BTreeMap::new();
    let unit_path = staging.join(UNITS);
    let mut map_output = mapped
        .then(|| ComponentWriter::create(&unit_path))
        .transpose()?;
    let mut corpus_selections = Vec::with_capacity(corpora.len());
    let (mut document_count, mut unit_count) = (0u32, 0u32);
    for input in corpora {
        let artifact = input.artifact;
        let recorded = artifact.recorded_identity();
        let documents = u32::try_from(artifact.document_count()).map_err(|_| document_limit())?;
        let first_document = document_count;
        document_count = document_count
            .checked_add(documents)
            .ok_or_else(document_limit)?;
        let local_units = match (input.unit_map, map_output.as_mut()) {
            (Some(path), Some(output)) => read_unit_map(
                path,
                &recorded.analysis_identity,
                documents,
                unit_count,
                output,
                cancellation,
            )?,
            _ => documents,
        };
        let sentence_exclusions = input
            .exclusions
            .as_deref()
            .map(|ordinals| exclusion_digest(ordinals, artifact.sentence_count()))
            .transpose()?;
        let artifact_identity = recorded.digest();
        corpus_selections.push(MiningCorpusSelection {
            source_identity: recorded.source_identity,
            analysis_identity: recorded.analysis_identity,
            artifact_identity,
            token_schema_identity: recorded.token_schema_identity,
            first_document,
            document_count: documents,
            first_unit: unit_count,
            unit_count: local_units,
            sentence_exclusions,
        });
        unit_count = unit_count
            .checked_add(local_units)
            .ok_or_else(document_limit)?;
    }
    let unit_mapping_digest = if let Some(map_output) = map_output {
        let component = map_output.finish()?;
        let digest = component.blake3.clone();
        components.insert(UNITS, component);
        Some(digest)
    } else {
        None
    };
    let included = request
        .include_units
        .map(|path| read_included_units(path, unit_count, cancellation))
        .transpose()?;
    let mut unit_reader = mapped.then(|| UnitReader::new(&unit_path)).transpose()?;
    let mut admission_units = (mapped && included.is_some())
        .then(|| UnitReader::new(&unit_path))
        .transpose()?;
    let pooled = corpora.len() > 1;
    let source_identity = combined_identity(&corpus_selections, b"source", |entry| {
        &entry.source_identity
    });
    let analysis_identity = combined_identity(&corpus_selections, b"analysis", |entry| {
        &entry.analysis_identity
    });
    let artifact_identity = combined_identity(&corpus_selections, b"artifact", |entry| {
        &entry.artifact_identity
    });
    let token_schema_identity = combined_identity(&corpus_selections, b"token-schema", |entry| {
        &entry.token_schema_identity
    });
    let mut selection = Selection {
        attribute: request.attribute.to_string(),
        value_encoding: if mixed {
            "utf8_string_array_with_lexical_mask"
        } else {
            "exact_utf8_string_array"
        },
        lexical_projection: lexical_selection,
        sequence_list,
        scope: if pooled {
            "prepared_corpora"
        } else {
            "prepared_corpus"
        },
        max_width: request.max_width,
        min_support: request.min_support,
        unit_count,
        unit_mode: if mapped {
            UnitMode::Mapped
        } else {
            UnitMode::Document
        },
        unit_mapping_digest,
        sentence_exclusions: None,
        corpora: None,
        included_units: included.as_ref().map(included_units_digest),
    };
    let budget = Arc::new(
        TempBudget::new(request.max_temp_bytes).with_spill_directory(
            request
                .destination
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .to_owned(),
        ),
    );
    let mut counts = Counts::with_policy(
        SpillPolicy {
            max_pending_bytes: 16 * 1024 * 1024,
            max_pending_keys: 65_536,
            merge_fan_in: 16,
        },
        Arc::clone(&budget),
    )?;
    counts.set_cancellation(cancellation.clone());
    let mut interner = HashSet::<Arc<str>>::new();
    let (mut sentences, mut tokens) = (0u64, 0u64);
    let limits = ExecutionLimits::default();
    for ((input, corpus), (projection, ordinals)) in
        corpora.iter().zip(&corpus_selections).zip(&projections)
    {
        if included.as_ref().is_some_and(|included| {
            included.range_cardinality(corpus.first_unit..corpus.first_unit + corpus.unit_count)
                == 0
        }) {
            continue;
        }
        let mut source = input
            .artifact
            .bound_sentence_source(projection)?
            .without_char_offsets()
            .with_decode_pool(Arc::clone(&pool))
            .with_cancellation(cancellation.clone());
        if let Some(exclusions) = &input.exclusions {
            source = source.with_excluded_sentences(Arc::clone(exclusions));
        }
        if let Some(included) = &included {
            source = source.with_admission(unit_admission(
                input.artifact,
                corpus,
                included,
                admission_units.as_mut(),
                cancellation,
            )?);
        }
        while let Some(batch) = source.next_batch(&limits)? {
            let ExecutionBatch::BoundTokenized {
                sentences: batch, ..
            } = batch
            else {
                return Err(io::Error::other("expected prepared token batches").into());
            };
            interner.clear();
            for sentence in batch {
                check_cancelled(cancellation)?;
                let document = u32::try_from(sentence.location.document_ordinal)
                    .ok()
                    .filter(|document| *document < corpus.document_count)
                    .ok_or_else(|| {
                        io::Error::other("document ordinal is outside the unit mapping")
                    })?;
                let document = corpus.first_document + document;
                let unit = match &mut unit_reader {
                    Some(reader) => reader.unit(document)?,
                    None => document,
                };
                let words = sentence.value.words();
                let mut history = Vec::with_capacity(usize::from(request.max_width));
                for index in 0..words.len() {
                    if index.is_multiple_of(4096) {
                        check_cancelled(cancellation)?;
                    }
                    let choice = words
                        .token(index)
                        .and_then(|token| project_symbol(token, ordinals, lexical_values.as_ref()));
                    let Some((value, lexical)) = choice else {
                        history.clear();
                        continue;
                    };
                    let symbol = if let Some(symbol) = interner.get(value) {
                        Arc::clone(symbol)
                    } else {
                        let symbol: Arc<str> = Arc::from(value);
                        interner.insert(Arc::clone(&symbol));
                        symbol
                    };
                    if history.len() == usize::from(request.max_width) {
                        history.remove(0);
                    }
                    history.push(Symbol {
                        value: symbol,
                        lexical,
                    });
                    for start in 0..history.len() {
                        let window = &history[start..];
                        let key = if let Some(selected) = &selected_sequences {
                            let Some(&id) = selected.get(window) else {
                                continue;
                            };
                            SequenceKey::Selected(id)
                        } else {
                            SequenceKey::Discovered(window.to_vec())
                        };
                        counts.add((key, unit), 1)?;
                    }
                }
                add_count(&mut tokens, words.len() as u64)?;
                add_count(&mut sentences, 1)?;
            }
        }
    }
    check_cancelled(cancellation)?;
    drop(interner);
    if pooled {
        selection.corpora = Some(corpus_selections);
    } else if let Some(corpus) = corpus_selections.pop() {
        selection.sentence_exclusions = corpus.sentence_exclusions;
    }
    let mut selection_hash = blake3::Hasher::new();
    selection_hash.update(b"lingrep.mine.selection/v1\0");
    selection_hash.update(artifact_identity.as_bytes());
    serde_json::to_writer(&mut selection_hash, &selection).map_err(io::Error::other)?;
    let selection_identity = selection_hash.finalize().to_hex().to_string();

    let mut drain = counts.into_sorted_drain()?;
    let (patterns, unit_count_rows) = if let Some(sequences) = &selection.sequence_list {
        let mut output = ComponentWriter::create(&staging.join(UNIT_COUNTS))?;
        let mut rows = 0;
        while let Some(((key, unit), count)) = drain.next_entry()? {
            check_cancelled(cancellation)?;
            let SequenceKey::Selected(sequence_id) = key else {
                return Err(io::Error::other("expected a selected sequence ID").into());
            };
            write_json_line(
                &mut output,
                &UnitCount {
                    sequence_id,
                    unit,
                    count: count as u64,
                },
            )?;
            add_count(&mut rows, 1)?;
        }
        components.insert(UNIT_COUNTS, output.finish()?);
        (sequences.count, Some(rows))
    } else {
        let mut patterns_output = ComponentWriter::create(&staging.join(PATTERNS))?;
        let mut bitmap_output = request
            .bitmaps
            .then(|| ComponentWriter::create(&staging.join(BITMAPS)))
            .transpose()?;
        let mut patterns = 0;
        let mut aggregate = PatternAggregate::default();
        while let Some(((key, unit), count)) = drain.next_entry()? {
            check_cancelled(cancellation)?;
            let SequenceKey::Discovered(key) = key else {
                return Err(io::Error::other("expected a discovered sequence").into());
            };
            if aggregate.values != key {
                if aggregate.write(
                    request.min_support,
                    mixed,
                    &mut patterns_output,
                    bitmap_output.as_mut(),
                )? {
                    add_count(&mut patterns, 1)?;
                }
                aggregate = PatternAggregate {
                    values: key,
                    ..PatternAggregate::default()
                };
            }
            add_count(&mut aggregate.occurrences, count as u64)?;
            aggregate.units.insert(unit);
        }
        if aggregate.write(
            request.min_support,
            mixed,
            &mut patterns_output,
            bitmap_output.as_mut(),
        )? {
            add_count(&mut patterns, 1)?;
        }
        components.insert(PATTERNS, patterns_output.finish()?);
        if let Some(writer) = bitmap_output {
            components.insert(BITMAPS, writer.finish()?);
        }
        (patterns, None)
    };
    let snapshot = drain.snapshot();
    let spill = MiningSpill {
        runs_created: snapshot.runs_created_total(),
        merge_count: snapshot.compaction_merge_count(),
        peak_pending_keys: snapshot.peak_buffered_keys(),
        initial_bytes_written: snapshot.initial_run_bytes_written(),
        total_bytes_written: snapshot.total_run_bytes_written(),
        records_written: snapshot.records_written_total(),
        records_read: snapshot.records_read_total(),
    };
    drop(drain);
    let manifest = MiningEnvelope {
        schema: SCHEMA,
        event: MiningEvent::Bundle(MiningManifest {
            source_identity,
            analysis_identity,
            artifact_identity,
            token_schema_identity,
            selection_identity,
            selection,
            components,
            sentences,
            tokens,
            patterns,
            unit_count_rows,
            peak_temp_bytes: budget.peak_used_bytes(),
            spill,
        }),
    };
    let mut writer = BufWriter::new(File::create(staging.join(MANIFEST))?);
    write_json_line(&mut writer, &manifest)?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    check_cancelled(cancellation)?;
    Ok(StagedMining {
        staging,
        destination: request.destination.to_owned(),
        manifest,
    })
}

enum LexicalValues {
    Strings(HashSet<String>),
    Pairs(HashMap<String, HashSet<String>>),
}

impl LexicalValues {
    fn contains(
        &self,
        token: BoundToken<'_>,
        qualifier: Option<AttributeOrdinal>,
        value: &str,
    ) -> bool {
        match self {
            Self::Strings(values) => values.contains(value),
            Self::Pairs(pairs) => qualifier
                .and_then(|ordinal| token.value(ordinal))
                .and_then(|attribute| match attribute {
                    AttributeValueRef::Scalar(key) => pairs.get(key),
                    _ => None,
                })
                .is_some_and(|values| values.contains(value)),
        }
    }
}

fn project_symbol<'a>(
    token: BoundToken<'a>,
    ordinals: &[AttributeOrdinal],
    lexical_values: Option<&LexicalValues>,
) -> Option<(&'a str, bool)> {
    if let (Some(values), Some(&ordinal)) = (lexical_values, ordinals.get(1))
        && let Some(AttributeValueRef::Scalar(value)) = token.value(ordinal)
        && values.contains(token, ordinals.get(2).copied(), value)
    {
        return Some((value, true));
    }
    match token.value(ordinals[0]) {
        Some(AttributeValueRef::Scalar(value)) => Some((value, false)),
        _ => None,
    }
}

const MAX_LIST_ROW_BYTES: u64 = 8 * 1024 * 1024;
const MAX_LIST_BYTES: u64 = 64 * 1024 * 1024;

fn open_input(path: &Path) -> Result<File, MiningError> {
    File::open(path).map_err(|source| MiningError::Input {
        path: path.to_owned(),
        source,
    })
}

fn read_input_list(
    path: &Path,
    cancellation: &CancellationFlag,
    mut accept: impl FnMut(u64, &[u8]) -> io::Result<()>,
) -> Result<InputList, MiningError> {
    let mut source = BufReader::new(open_input(path)?);
    let mut row = Vec::new();
    let mut hasher = blake3::Hasher::new();
    let mut bytes = 0;
    let mut count = 0;
    loop {
        check_cancelled(cancellation)?;
        row.clear();
        let read = (&mut source)
            .take(MAX_LIST_ROW_BYTES + 1)
            .read_until(b'\n', &mut row)? as u64;
        if read == 0 {
            break;
        }
        bytes += read;
        let error = |message| {
            MiningError::Argument(format!(
                "{} at line {}: {message}",
                path.display(),
                count + 1
            ))
        };
        if read > MAX_LIST_ROW_BYTES || bytes > MAX_LIST_BYTES {
            return Err(error("row exceeds 8 MiB or list exceeds 64 MiB".into()));
        }
        accept(count, &row).map_err(|cause| error(cause.to_string()))?;
        hasher.update(&row);
        count += 1;
    }
    Ok(InputList {
        count,
        digest: hasher.finalize().to_hex().to_string(),
    })
}

fn add_count(total: &mut u64, increment: u64) -> io::Result<()> {
    *total = total
        .checked_add(increment)
        .ok_or_else(|| io::Error::other("mining count overflow"))?;
    Ok(())
}

fn document_limit() -> MiningError {
    MiningError::Argument(
        "mining supports at most 2^32-1 documents across the selected corpora".into(),
    )
}

fn combined_identity(
    corpora: &[MiningCorpusSelection],
    field: &[u8],
    value: impl Fn(&MiningCorpusSelection) -> &str,
) -> String {
    if let [corpus] = corpora {
        return value(corpus).to_owned();
    }
    let mut digest = blake3::Hasher::new();
    digest.update(b"lingrep.mine.corpora/v1\0");
    digest.update(field);
    for corpus in corpora {
        let identity = value(corpus).as_bytes();
        digest.update(&(identity.len() as u64).to_le_bytes());
        digest.update(identity);
    }
    digest.finalize().to_hex().to_string()
}

fn unit_admission(
    artifact: &CorpusArtifact,
    corpus: &MiningCorpusSelection,
    included: &RoaringBitmap,
    mut units: Option<&mut UnitReader>,
    cancellation: &CancellationFlag,
) -> Result<SentenceAdmission, MiningError> {
    let mut documents = RoaringTreemap::new();
    for ordinal in 0..corpus.document_count {
        if ordinal.is_multiple_of(4096) {
            check_cancelled(cancellation)?;
        }
        let global_document = corpus.first_document + ordinal;
        let unit = match units.as_deref_mut() {
            Some(reader) => reader.unit(global_document)?,
            None => global_document,
        };
        if included.contains(unit) {
            let document = artifact.locations.document(u64::from(ordinal))?;
            documents.insert(document.document_id.get());
        }
    }
    Ok(SentenceAdmission::Documents(documents))
}

fn read_included_units(
    path: &Path,
    unit_count: u32,
    cancellation: &CancellationFlag,
) -> Result<RoaringBitmap, MiningError> {
    let invalid = |message: &str| {
        MiningError::Argument(format!("included units {}: {message}", path.display()))
    };
    let mut source = BufReader::new(open_input(path)?);
    let mut row = Vec::new();
    let mut units = RoaringBitmap::new();
    loop {
        check_cancelled(cancellation)?;
        read_mapping_line(&mut source, &mut row, &invalid)?;
        if row.is_empty() {
            return Ok(units);
        }
        let unit: u32 =
            serde_json::from_slice(&row).map_err(|error| invalid(&error.to_string()))?;
        if unit >= unit_count {
            return Err(invalid(&format!("unit {unit} is outside 0..{unit_count}")));
        }
        units.insert(unit);
    }
}

fn included_units_digest(units: &RoaringBitmap) -> InputList {
    let mut digest = blake3::Hasher::new();
    digest.update(b"lingrep.mine.included-units/v1\0");
    for ordinal in units {
        digest.update(&ordinal.to_le_bytes());
    }
    InputList {
        count: units.len(),
        digest: digest.finalize().to_hex().to_string(),
    }
}

fn check_cancelled(flag: &CancellationFlag) -> io::Result<()> {
    if flag.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "mining cancelled",
        ));
    }
    Ok(())
}

fn exclusion_digest(
    ordinals: &RoaringTreemap,
    sentence_count: u64,
) -> Result<ExcludedSentences, MiningError> {
    if ordinals
        .max()
        .is_some_and(|ordinal| ordinal >= sentence_count)
    {
        return Err(MiningError::Argument(
            "excluded sentence ordinal is out of range".into(),
        ));
    }
    let mut digest = blake3::Hasher::new();
    digest.update(b"lingrep.mine.excluded-sentences/v1\0");
    for ordinal in ordinals {
        digest.update(&ordinal.to_le_bytes());
    }
    Ok(ExcludedSentences {
        count: ordinals.len(),
        digest: digest.finalize().to_hex().to_string(),
    })
}

#[derive(Default)]
struct PatternAggregate {
    values: Sequence,
    occurrences: u64,
    units: RoaringBitmap,
}

impl PatternAggregate {
    fn write(
        &self,
        min_support: u64,
        mixed: bool,
        rows: &mut ComponentWriter,
        bitmaps: Option<&mut ComponentWriter>,
    ) -> io::Result<bool> {
        let support = self.units.len();
        if support < min_support {
            return Ok(false);
        }
        let bitmap = if let Some(bitmaps) = bitmaps {
            let reference = BitmapReference {
                offset: bitmaps.bytes,
                bytes: self.units.serialized_size(),
            };
            self.units.serialize_into(bitmaps)?;
            Some(reference)
        } else {
            None
        };
        write_json_line(
            rows,
            &Pattern {
                values: self
                    .values
                    .iter()
                    .map(|symbol| symbol.value.as_ref())
                    .collect(),
                lexical_mask: mixed.then(|| {
                    self.values
                        .iter()
                        .enumerate()
                        .fold(0, |mask, (position, symbol)| {
                            mask | (u8::from(symbol.lexical) << position)
                        })
                }),
                occurrences: self.occurrences,
                support,
                bitmap,
            },
        )?;
        Ok(true)
    }
}

fn read_unit_map(
    path: &Path,
    analysis_identity: &str,
    documents: u32,
    first_unit: u32,
    output: &mut ComponentWriter,
    cancellation: &CancellationFlag,
) -> Result<u32, MiningError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Header {
        analysis_identity: String,
        unit_count: u32,
    }

    let invalid =
        |message: &str| MiningError::Argument(format!("unit map {}: {message}", path.display()));
    let mut source = BufReader::new(open_input(path)?);
    let mut row = Vec::new();
    read_mapping_line(&mut source, &mut row, &invalid)?;
    let header: Header = serde_json::from_slice(&row)
        .map_err(|error| invalid(&format!("invalid header: {error}")))?;
    if header.analysis_identity != analysis_identity {
        return Err(invalid(
            "analysis identity does not match the prepared corpus",
        ));
    }
    if header.unit_count > documents {
        return Err(invalid("unit count exceeds the number of documents"));
    }
    first_unit
        .checked_add(header.unit_count)
        .ok_or_else(document_limit)?;
    let mut seen = RoaringBitmap::new();
    for document in 0..documents {
        if document.is_multiple_of(4096) {
            check_cancelled(cancellation)?;
        }
        read_mapping_line(&mut source, &mut row, &invalid)?;
        let unit: u32 = serde_json::from_slice(&row)
            .map_err(|error| invalid(&format!("document ordinal {document}: {error}")))?;
        if unit >= header.unit_count {
            return Err(invalid(&format!(
                "unit {unit} for document ordinal {document} is out of range"
            )));
        }
        seen.insert(unit);
        output.write_all(&(first_unit + unit).to_le_bytes())?;
    }
    if !source.fill_buf()?.is_empty() {
        return Err(invalid("expected exactly one unit per document"));
    }
    if seen.len() != u64::from(header.unit_count) {
        return Err(invalid(
            "every declared unit must be assigned to a document",
        ));
    }
    Ok(header.unit_count)
}

fn read_mapping_line(
    source: &mut BufReader<File>,
    row: &mut Vec<u8>,
    invalid: &impl Fn(&str) -> MiningError,
) -> Result<(), MiningError> {
    row.clear();
    source.take(4097).read_until(b'\n', row)?;
    if row.len() > 4096 {
        return Err(invalid("a line exceeds 4096 bytes"));
    }
    Ok(())
}

struct UnitReader {
    source: BufReader<File>,
    current: Option<(u32, u32)>,
}

impl UnitReader {
    fn new(path: &Path) -> Result<Self, MiningError> {
        Ok(Self {
            source: BufReader::new(open_input(path)?),
            current: None,
        })
    }

    fn unit(&mut self, document: u32) -> io::Result<u32> {
        if let Some((previous, unit)) = self.current {
            if previous == document {
                return Ok(unit);
            }
            if previous > document {
                return Err(io::Error::other("prepared documents are out of order"));
            }
        }
        let first = self.current.map_or(0, |(previous, _)| previous + 1);
        let mut bytes = [0; 4];
        self.source.seek_relative(i64::from(document - first) * 4)?;
        self.source.read_exact(&mut bytes)?;
        let unit = u32::from_le_bytes(bytes);
        self.current = Some((document, unit));
        Ok(unit)
    }
}

struct ComponentWriter {
    file: BufWriter<File>,
    hash: blake3::Hasher,
    bytes: u64,
}

impl ComponentWriter {
    fn create(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: BufWriter::with_capacity(64 * 1024, File::create(path)?),
            hash: blake3::Hasher::new(),
            bytes: 0,
        })
    }

    fn finish(mut self) -> io::Result<Component> {
        self.flush()?;
        self.file.get_ref().sync_all()?;
        Ok(Component {
            bytes: self.bytes,
            blake3: self.hash.finalize().to_hex().to_string(),
        })
    }
}

impl Write for ComponentWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.file.write(bytes)?;
        self.hash.update(&bytes[..count]);
        add_count(&mut self.bytes, count as u64)?;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn write_json_line(writer: &mut impl Write, record: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, record).map_err(io::Error::other)?;
    writer.write_all(b"\n")
}
