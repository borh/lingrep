use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lingrep_core::execution::{
    CancellationFlag, ExecutionBatch, ExecutionError, ExecutionLimits, SentenceBatchSource,
};
use lingrep_core::spill::{SortedRunCounts, SpillPolicy, TempBudget};
use lingrep_core::token_match::{AttributeKey, AttributeKind, AttributeValueRef};
use roaring::{RoaringBitmap, RoaringTreemap};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::publication::StagingDirectory;
use crate::{CorpusArtifact, CorpusError, PublicationError};

pub const SCHEMA: &str = "lingrep.mine/v1";
pub const MAX_WIDTH: u8 = 5;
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

#[derive(Debug, thiserror::Error)]
pub enum MiningError {
    #[error("{0}")]
    Argument(String),
    #[error(transparent)]
    Io(#[from] io::Error),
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
    peak_temp_bytes: u64,
    spill: MiningSpill,
}

#[derive(Serialize, JsonSchema)]
struct Selection {
    attribute: String,
    value_encoding: &'static str,
    scope: &'static str,
    max_width: u8,
    min_support: u64,
    unit_count: u32,
    unit_mode: UnitMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit_mapping_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sentence_exclusions: Option<ExcludedSentences>,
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

#[derive(Serialize, JsonSchema)]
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
    values: &'a [Arc<str>],
    occurrences: u64,
    support: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    bitmap: Option<BitmapReference>,
}

#[derive(Serialize)]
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

type Sequence = Vec<Arc<str>>;
type Counts = SortedRunCounts<(Sequence, u32)>;

pub fn stage_mining(
    artifact: &CorpusArtifact,
    request: MiningRequest<'_>,
    pool: Arc<rayon::ThreadPool>,
    cancellation: &CancellationFlag,
) -> Result<StagedMining, MiningError> {
    if !(1..=MAX_WIDTH).contains(&request.max_width) || request.min_support == 0 {
        return Err(MiningError::Argument(
            "expected a width from 1 to 5 and positive minimum support".into(),
        ));
    }
    let schema = artifact.token_schema()?;
    if schema.kind_for_key(&request.attribute) != Some(AttributeKind::Scalar) {
        return Err(MiningError::Argument(format!(
            "attribute {} must be a scalar in this prepared corpus",
            request.attribute
        )));
    }
    let projection = schema
        .bind_projection([request.attribute.clone()])
        .map_err(|error| MiningError::Argument(error.to_string()))?;
    let ordinal = projection
        .ordinal_for_key(&request.attribute)
        .ok_or_else(|| {
            MiningError::Argument("selected attribute is absent from the projection".into())
        })?;
    let documents = u32::try_from(artifact.document_count())
        .map_err(|_| MiningError::Argument("mining supports at most 2^32-1 documents".into()))?;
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
    let recorded = artifact.recorded_identity();
    let artifact_identity = recorded.digest();
    let mut components = BTreeMap::new();
    let mut unit_reader = None;
    let mut unit_count = documents;
    let mut unit_mapping_digest = None;
    if let Some(path) = request.unit_map {
        let mut map_output = ComponentWriter::create(&staging.join(UNITS))?;
        unit_count = read_unit_map(
            path,
            &recorded.analysis_identity,
            documents,
            &mut map_output,
            cancellation,
        )?;
        let component = map_output.finish()?;
        unit_mapping_digest = Some(component.blake3.clone());
        components.insert(UNITS, component);
        unit_reader = Some(UnitReader::new(&staging.join(UNITS))?);
    }
    let sentence_exclusions = request
        .exclusions
        .as_deref()
        .map(|ordinals| exclusion_digest(ordinals, artifact.sentence_count()))
        .transpose()?;
    let selection = Selection {
        attribute: request.attribute.to_string(),
        value_encoding: "exact_utf8_string_array",
        scope: "prepared_corpus",
        max_width: request.max_width,
        min_support: request.min_support,
        unit_count,
        unit_mode: if unit_reader.is_some() {
            UnitMode::Mapped
        } else {
            UnitMode::Document
        },
        unit_mapping_digest,
        sentence_exclusions,
    };
    let mut selection_hash = blake3::Hasher::new();
    selection_hash.update(b"lingrep.mine.selection/v1\0");
    selection_hash.update(artifact_identity.as_bytes());
    serde_json::to_writer(&mut selection_hash, &selection).map_err(io::Error::other)?;
    let selection_identity = selection_hash.finalize().to_hex().to_string();

    let mut source = artifact
        .bound_sentence_source(&projection)?
        .without_char_offsets()
        .with_decode_pool(pool)
        .with_cancellation(cancellation.clone());
    if let Some(exclusions) = request.exclusions {
        source = source.with_excluded_sentences(exclusions);
    }
    let budget = Arc::new(TempBudget::new(request.max_temp_bytes));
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
                .filter(|document| *document < documents)
                .ok_or_else(|| io::Error::other("document ordinal is outside the unit mapping"))?;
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
                let Some(AttributeValueRef::Scalar(value)) =
                    words.token(index).and_then(|token| token.value(ordinal))
                else {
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
                history.push(symbol);
                for start in 0..history.len() {
                    counts.add((history[start..].to_vec(), unit), 1)?;
                }
            }
            add_count(&mut tokens, words.len() as u64)?;
            add_count(&mut sentences, 1)?;
        }
    }
    check_cancelled(cancellation)?;
    drop(source);
    drop(interner);

    let mut patterns_output = ComponentWriter::create(&staging.join(PATTERNS))?;
    let mut bitmap_output = request
        .bitmaps
        .then(|| ComponentWriter::create(&staging.join(BITMAPS)))
        .transpose()?;
    let mut patterns = 0;
    let mut aggregate = PatternAggregate::default();
    let mut drain = counts.into_sorted_drain()?;
    while let Some(((key, unit), count)) = drain.next_entry()? {
        check_cancelled(cancellation)?;
        if aggregate.values != key {
            if aggregate.write(
                request.min_support,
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
        &mut patterns_output,
        bitmap_output.as_mut(),
    )? {
        add_count(&mut patterns, 1)?;
    }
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
    components.insert(PATTERNS, patterns_output.finish()?);
    if let Some(writer) = bitmap_output {
        components.insert(BITMAPS, writer.finish()?);
    }
    let manifest = MiningEnvelope {
        schema: SCHEMA,
        event: MiningEvent::Bundle(MiningManifest {
            source_identity: recorded.source_identity,
            analysis_identity: recorded.analysis_identity,
            artifact_identity,
            token_schema_identity: recorded.token_schema_identity,
            selection_identity,
            selection,
            components,
            sentences,
            tokens,
            patterns,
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

fn add_count(total: &mut u64, increment: u64) -> io::Result<()> {
    *total = total
        .checked_add(increment)
        .ok_or_else(|| io::Error::other("mining count overflow"))?;
    Ok(())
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
                values: &self.values,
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
    let mut source = BufReader::new(File::open(path)?);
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
        output.write_all(&unit.to_le_bytes())?;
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
    fn new(path: &Path) -> io::Result<Self> {
        Ok(Self {
            source: BufReader::new(File::open(path)?),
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
