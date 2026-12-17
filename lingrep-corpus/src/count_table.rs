//! Per-(document, entry) count tables for one catalog run over a prepared
//! artifact.
//!
//! A table is a directory of little-endian arrays and a `header.json`. It is
//! stored beside the artifact, not inside it, and is keyed by the artifact's
//! analysis identity, the catalog fingerprint and the matcher revision that
//! produced it. [`CountTable::open`] rejects a table whose key differs from the
//! caller's.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lingrep_core::execution::CancellationFlag;
use lingrep_core::fsm::CompiledCatalog;
use lingrep_core::spill::{SortedDrain, SortedRunCounts, SpillPolicy, TempBudget};
use memmap2::{Mmap, MmapMut, MmapOptions};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::AnalysisIdentity;
use crate::publication::StagingDirectory;
use crate::sidecar::{self, EnvelopeError, HEADER, KeyFields};
use crate::value_slots::DocumentSlots;

mod contrast;
mod entry;
pub use entry::{
    DocumentCount, DocumentOccurrences, DocumentPosition, EntrySentences, SentenceCount,
};
mod key_subset;

#[derive(Clone, Copy)]
struct EntryId(u32);

pub use contrast::{
    Contrast, ContrastRow, ContrastRows, Direction, RankedContrast, ScopeCount, ScopeRelation,
    Scopes,
};
pub use key_subset::{KeyEquals, KeyFieldError, KeySubset};

#[cfg(not(target_endian = "little"))]
compile_error!("count tables map little-endian arrays in place");

pub const COUNT_TABLE_FORMAT: &str = "lingrep.count-table";
pub const COUNT_TABLE_VERSION: u32 = 4;

const DOCUMENT_MAJOR_PAIRS: u64 = 2_000_000;
const DOCUMENT_MAJOR_WINDOW_BYTES: usize = 256 * 1024 * 1024;
// The CLI reserves 16 writer descriptors, including the two output files.
const TRANSPOSE_WINDOWS_PER_PASS: usize = 14;
const TRANSPOSE_BUCKET_BUFFER_ROWS: usize = 4096;

const VALUE_OFFSETS: &str = "value_offsets.u64";
const VALUES: &str = "values.utf8";
const ENTRY_KEY_OFFSETS: &str = "entry_key_offsets.u64";
const ENTRY_KEYS: &str = "entry_keys.u32";
const ENTRY_PAIR_OFFSETS: &str = "entry_pair_offsets.u64";
const PAIR_DOCUMENTS: &str = "pair_documents.u32";
const PAIR_COUNTS: &str = "pair_counts.u32";
const ENTRY_SENTENCE_OFFSETS: &str = "entry_sentence_offsets.u64";
const ENTRY_SENTENCES: &str = "entry_sentences.u32";
const ENTRY_SENTENCE_COUNTS: &str = "entry_sentence_counts.u32";
const RANKED_ENTRIES: &str = "ranked_entries.u32";
const RANKED_TOTALS: &str = "ranked_totals.u64";
const DOCUMENT_PAIR_OFFSETS: &str = "document_pair_offsets.u64";
const DOCUMENT_ENTRIES: &str = "document_entries.u32";
const DOCUMENT_COUNTS: &str = "document_counts.u32";
const DOCUMENT_PATTERN_OFFSETS: &str = "document_pattern_offsets.u64";
const DOCUMENT_PATTERNS: &str = "document_patterns.u32";
const DOCUMENT_PATTERN_COUNTS: &str = "document_pattern_counts.u64";
const DOCUMENT_IDS: &str = "document_ids.u64";
const DOCUMENT_SENTENCES: &str = "document_sentences.u64";
const DOCUMENT_TOKENS: &str = "document_tokens.u64";
const ENTRY_TOTALS_SCRATCH: &str = "entry_totals.scratch";

/// Every file of a published table besides [`HEADER`].
const SECTIONS: [&str; 21] = [
    VALUE_OFFSETS,
    VALUES,
    ENTRY_KEY_OFFSETS,
    ENTRY_KEYS,
    ENTRY_PAIR_OFFSETS,
    PAIR_DOCUMENTS,
    PAIR_COUNTS,
    ENTRY_SENTENCE_OFFSETS,
    ENTRY_SENTENCES,
    ENTRY_SENTENCE_COUNTS,
    RANKED_ENTRIES,
    RANKED_TOTALS,
    DOCUMENT_PAIR_OFFSETS,
    DOCUMENT_ENTRIES,
    DOCUMENT_COUNTS,
    DOCUMENT_PATTERN_OFFSETS,
    DOCUMENT_PATTERNS,
    DOCUMENT_PATTERN_COUNTS,
    DOCUMENT_IDS,
    DOCUMENT_SENTENCES,
    DOCUMENT_TOKENS,
];

/// The header and sections of a table whose header reads as this format.
pub(crate) const TABLE_LAYOUT: crate::siblings::Layout = crate::siblings::Layout {
    descriptor: HEADER,
    components: |path| {
        read_header(path)
            .ok()
            .map(|_| SECTIONS.iter().map(|name| (*name).to_owned()).collect())
    },
};

const CANCELLATION_INTERVAL: usize = 1 << 20;

/// What a table's counts depend on. A reader serves a table only when all
/// three equal the current artifact, catalog and matcher.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountTableKey {
    pub analysis_identity: AnalysisIdentity,
    pub catalog_fingerprint: String,
    pub matcher_revision: String,
}

impl CountTableKey {
    /// The first field in which `other` differs, as `(name, this key's
    /// value, the other's value)`.
    pub fn first_difference(&self, other: &Self) -> Option<(&'static str, String, String)> {
        sidecar::first_difference(self.fields(), other.fields())
    }

    fn fields(&self) -> KeyFields<3> {
        [
            ("analysis identity", self.analysis_identity.to_string()),
            ("catalog fingerprint", self.catalog_fingerprint.clone()),
            ("matcher revision", self.matcher_revision.clone()),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Surface,
    Unit,
    Term,
    Key,
    LexicalKey,
}

/// The shape of an entry key: its kind and, for keys, the field names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSchema {
    pub kind: GroupKind,
    pub names: Vec<String>,
}

/// One document with at least one admitted sentence in the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentTotals {
    pub document_id: u64,
    pub sentences: u64,
    pub tokens: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Group<'a> {
    Surface(&'a str),
    Unit(&'a str),
    Term(&'a str),
    /// Fields in catalog order; a lexical key's list field is a `List`.
    Key(Vec<(&'a str, FieldValue<'a>)>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldValue<'a> {
    Scalar(&'a str),
    List(Vec<&'a str>),
}

#[derive(Debug, thiserror::Error)]
pub enum CountTableError {
    #[error(transparent)]
    Publication(#[from] crate::PublicationError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("count table header is not valid: {0}")]
    Header(#[from] serde_json::Error),
    #[error(
        "{path} is a {found} version {version} table, not {COUNT_TABLE_FORMAT} version {COUNT_TABLE_VERSION}; rebuild it with `ling summarize --write-table`"
    )]
    UnsupportedFormat {
        path: PathBuf,
        found: String,
        version: u32,
    },
    #[error(
        "Count table '{path}' was built with a different {field}. Rebuild it with 'ling summarize --write-table' (saved: {found}; current: {expected})"
    )]
    KeyMismatch {
        path: PathBuf,
        field: &'static str,
        expected: String,
        found: String,
    },
    #[error(
        "count table does not cover the whole {scope}. Run `ling summarize --write-table` with a new output path."
    )]
    IncompleteCoverage { scope: &'static str },
    #[error("count table is corrupt: {0}")]
    Corrupt(String),
    #[error("count table writer: {0}")]
    Writer(String),
    #[error(
        "destination already exists at {0}; the existing count table was preserved; choose a new --write-table path"
    )]
    DestinationExists(PathBuf),
    #[error("entry key exceeds the {0} encoded-value limit")]
    GroupLimit(usize),
    #[error("count table work was cancelled")]
    Cancelled,
    #[error(
        "{0} is a count table that `ling corpus prune --execute` renamed for deletion and did not finish deleting; run it again to delete it"
    )]
    PruneLeftover(PathBuf),
}

impl From<EnvelopeError> for CountTableError {
    fn from(error: EnvelopeError) -> Self {
        match error {
            EnvelopeError::Io(error) => Self::Io(error),
            EnvelopeError::Header(error) => Self::Header(error),
            EnvelopeError::UnsupportedFormat {
                path,
                found,
                version,
            } => Self::UnsupportedFormat {
                path,
                found,
                version,
            },
            EnvelopeError::KeyMismatch {
                path,
                field,
                expected,
                found,
            } => Self::KeyMismatch {
                path,
                field,
                expected,
                found,
            },
            EnvelopeError::DestinationExists(path) => Self::DestinationExists(path),
            EnvelopeError::Publication(error) => Self::Publication(error),
        }
    }
}

fn corrupt(message: impl Into<String>) -> CountTableError {
    CountTableError::Corrupt(message.into())
}

fn checked_sum(total: u64, value: u64, name: &str) -> Result<u64, CountTableError> {
    total
        .checked_add(value)
        .ok_or_else(|| corrupt(format!("sum of {name} exceeds u64::MAX")))
}

fn writer_error(message: impl Into<String>) -> CountTableError {
    CountTableError::Writer(message.into())
}

#[cfg(debug_assertions)]
fn pause_for_test(phase: &str, cancellation: &CancellationFlag) {
    if std::env::var("LINGREP_TEST_PAUSE_COUNT_TABLE").is_ok_and(|named| named == phase) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !cancellation.is_cancelled() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(not(debug_assertions))]
fn pause_for_test(_phase: &str, _cancellation: &CancellationFlag) {}

fn cancelled_or(cancellation: &CancellationFlag, error: CountTableError) -> CountTableError {
    if cancellation.is_cancelled() {
        CountTableError::Cancelled
    } else {
        error
    }
}

fn check_cancellation(cancellation: &CancellationFlag) -> Result<(), CountTableError> {
    if cancellation.is_cancelled() {
        Err(CountTableError::Cancelled)
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PatternHeader {
    name: String,
    entries: [u64; 2],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    format: String,
    version: u32,
    key: CountTableKey,
    patterns: Vec<PatternHeader>,
    schemas: Vec<GroupSchema>,
    values: u64,
    value_bytes: u64,
    entries: u64,
    key_words: u64,
    pairs: u64,
    sentences: u64,
    documents: u64,
    document_patterns: u64,
}

fn key_payload_len(schema: &GroupSchema, words: &[u32], values: u64) -> Option<usize> {
    let rank_ok = |rank: u32| u64::from(rank) < values;
    match schema.kind {
        GroupKind::Surface | GroupKind::Unit | GroupKind::Term => {
            words.first().copied().filter(|rank| rank_ok(*rank))?;
            Some(1)
        }
        GroupKind::Key => {
            let fields = words.get(..schema.names.len())?;
            fields
                .iter()
                .all(|rank| rank_ok(*rank))
                .then_some(fields.len())
        }
        GroupKind::LexicalKey => {
            let mut at = 0usize;
            for _ in &schema.names {
                let marker = *words.get(at)?;
                let width = if marker == 0 { 1 } else { marker as usize - 1 };
                let ranks = words.get(at + 1..at + 1 + width)?;
                if !ranks.iter().all(|rank| rank_ok(*rank)) {
                    return None;
                }
                at += 1 + width;
            }
            Some(at)
        }
    }
}

/// A key field in the order of a pattern's entries: a scalar precedes a
/// list, and lists compare by their ranks in turn.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum OrderedField<'w> {
    Scalar(u32),
    List(&'w [u32]),
}

/// An entry's place among its pattern's entries: surfaces, then units, then
/// terms, each by value rank; then keys by the position of their schema
/// among the schemas of its kind and by their fields, an ordinary key and a
/// lexical key comparing field by field.
fn entry_order<'w>(
    schemas: &[GroupSchema],
    schema: u32,
    words: &'w [u32],
) -> Option<(u8, usize, Vec<OrderedField<'w>>)> {
    let shape = schemas.get(schema as usize)?;
    let position = schemas[..schema as usize]
        .iter()
        .filter(|other| other.kind == shape.kind)
        .count();
    let single = |kind| Some((kind, 0, vec![OrderedField::Scalar(*words.first()?)]));
    match shape.kind {
        GroupKind::Surface => single(0),
        GroupKind::Unit => single(1),
        GroupKind::Term => single(2),
        GroupKind::Key => Some((
            3,
            position,
            words
                .iter()
                .map(|rank| OrderedField::Scalar(*rank))
                .collect(),
        )),
        GroupKind::LexicalKey => {
            let mut fields = Vec::with_capacity(shape.names.len());
            let mut at = 0usize;
            for _ in &shape.names {
                let marker = *words.get(at)?;
                if marker == 0 {
                    fields.push(OrderedField::Scalar(*words.get(at + 1)?));
                    at += 2;
                } else {
                    let width = marker as usize - 1;
                    fields.push(OrderedField::List(words.get(at + 1..at + 1 + width)?));
                    at += 1 + width;
                }
            }
            Some((3, position, fields))
        }
    }
}

struct Staged {
    path: PathBuf,
    writer: BufWriter<File>,
}

impl Staged {
    fn create(directory: &Path, name: &str) -> Result<Self, CountTableError> {
        let path = directory.join(name);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(Self {
            path,
            writer: BufWriter::with_capacity(1 << 20, file),
        })
    }

    fn u32(&mut self, value: u32) -> Result<(), CountTableError> {
        Ok(self.writer.write_all(&value.to_le_bytes())?)
    }

    fn u64(&mut self, value: u64) -> Result<(), CountTableError> {
        Ok(self.writer.write_all(&value.to_le_bytes())?)
    }

    fn finish(self) -> Result<PathBuf, CountTableError> {
        let file = self
            .writer
            .into_inner()
            .map_err(|error| CountTableError::Io(error.into_error()))?;
        file.sync_all()?;
        Ok(self.path)
    }
}

struct OpenEntry {
    pair: Option<(u32, u64)>,
    last_sentence: Option<u64>,
    total: u64,
}

struct Streams {
    document_pairs: MmapMut,
    entry_keys: Staged,
    entry_key_offsets: Staged,
    entry_pair_offsets: Staged,
    pair_documents: Staged,
    pair_counts: Staged,
    entry_sentence_offsets: Staged,
    entry_sentences: Staged,
    entry_sentence_counts: Staged,
    entry_totals: Staged,
}

/// A staged dictionary. Value ranks are byte-order positions in the same
/// files that the finished table will publish.
pub struct CountTableVocabulary {
    offsets: Option<Mmap>,
    text: Option<Mmap>,
    staging: StagingDirectory,
    destination: PathBuf,
}

impl CountTableVocabulary {
    /// Streams distinct, ascending values. The empty string has a valid rank
    /// even when the entire text file is empty.
    pub fn stage<S: AsRef<str>>(
        destination: &Path,
        values: impl IntoIterator<Item = std::io::Result<S>>,
    ) -> Result<Self, CountTableError> {
        if destination.exists() {
            return Err(CountTableError::DestinationExists(
                destination.to_path_buf(),
            ));
        }
        let staging = StagingDirectory::create_beside(destination)?
            .ok_or_else(|| writer_error("destination has no file name"))?;
        let mut offsets = Staged::create(&staging.path, VALUE_OFFSETS)?;
        let mut text = Staged::create(&staging.path, VALUES)?;
        offsets.u64(0)?;
        let mut bytes = 0u64;
        let mut previous: Option<S> = None;
        for (rank, value) in values.into_iter().enumerate() {
            let value = value?;
            if rank >= u32::MAX as usize {
                return Err(writer_error("more than 2^32-1 values"));
            }
            if previous
                .as_ref()
                .is_some_and(|last| last.as_ref() >= value.as_ref())
            {
                return Err(writer_error("values are not strictly ascending"));
            }
            text.writer.write_all(value.as_ref().as_bytes())?;
            bytes += value.as_ref().len() as u64;
            offsets.u64(bytes)?;
            previous = Some(value);
        }
        Ok(Self {
            offsets: map_file(&File::open(offsets.finish()?)?)?,
            text: map_file(&File::open(text.finish()?)?)?,
            staging,
            destination: destination.to_owned(),
        })
    }

    /// Looks up a value while the scan's local ranks are being reconciled.
    pub fn rank(&self, value: &str) -> Result<u32, CountTableError> {
        self.rank_near(value, u32::MAX)
    }

    /// Checks a previous rank and its successor before searching. A stale
    /// hint, including one from another field, cannot change the result.
    pub fn rank_near(&self, value: &str, previous: u32) -> Result<u32, CountTableError> {
        let offsets = cast::<u64>(self.offsets.as_ref(), VALUE_OFFSETS)?;
        let bytes = self.text.as_deref().unwrap_or_default();
        let mut low = 0;
        let mut high = offsets.len() - 1;
        let index = previous as usize;
        if index < high {
            let start = offsets[index] as usize;
            let end = offsets[index + 1] as usize;
            if &bytes[start..end] == value.as_bytes() {
                return Ok(previous);
            }
            if index + 1 < high && &bytes[end..offsets[index + 2] as usize] == value.as_bytes() {
                return Ok(previous + 1);
            }
        }
        while low < high {
            let mid = low + (high - low) / 2;
            let text = &bytes[offsets[mid] as usize..offsets[mid + 1] as usize];
            match text.cmp(value.as_bytes()) {
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
                std::cmp::Ordering::Equal => return Ok(mid as u32),
            }
        }
        Err(writer_error("value is absent from the staged vocabulary"))
    }
}

/// Writes one table from a stream of entries in (pattern, key) order, each
/// followed by the sentences it occurs in, in ascending order.
///
/// The table becomes visible at its destination only when
/// [`StagedCountTable::publish`] succeeds; dropping the writer or the staged
/// table earlier removes the staging directory.
pub struct CountTableWriter {
    destination: PathBuf,
    key: CountTableKey,
    patterns: Vec<PatternHeader>,
    schemas: Vec<GroupSchema>,
    values: u64,
    value_bytes: u64,
    documents: u64,
    streams: Option<Streams>,
    current_pattern: Option<usize>,
    document_ids: Option<Mmap>,
    staging: StagingDirectory,
    entries: u64,
    key_words: u64,
    pairs: u64,
    sentences: u64,
    document_patterns: u64,
    open: Option<OpenEntry>,
    last_key: Option<(u32, Vec<u32>)>,
    pool: Option<Arc<rayon::ThreadPool>>,
    temp_budget: Arc<TempBudget>,
}

impl CountTableWriter {
    /// Checks that the destination is absent and its parent permits creating output;
    /// publication uses [`crate::rename_noreplace`].
    pub fn check_destination(destination: &Path) -> Result<(), CountTableError> {
        match fs::symlink_metadata(destination) {
            Ok(_) => {
                return Err(CountTableError::DestinationExists(
                    destination.to_path_buf(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let staging = StagingDirectory::create_beside(destination)?
            .ok_or_else(|| writer_error("destination has no file name"))?;
        File::create(staging.path.join("write-probe"))?;
        Ok(())
    }

    /// Starts a table at `destination`, which must not exist.
    ///
    /// `values` is the vocabulary that key words index, strictly ascending. `documents` lists each document with an admitted
    /// sentence, with strictly ascending document IDs; a pair's document is an
    /// index into this list.
    pub fn create<S: AsRef<str>>(
        destination: &Path,
        key: CountTableKey,
        patterns: Vec<String>,
        schemas: Vec<GroupSchema>,
        values: &[S],
        documents: &[DocumentTotals],
    ) -> Result<Self, CountTableError> {
        let vocabulary = CountTableVocabulary::stage(destination, values.iter().map(Ok))?;
        Self::from_vocabulary(
            vocabulary,
            key,
            patterns,
            schemas,
            documents.iter().copied().map(Ok),
        )
    }

    /// Starts a writer from staged vocabulary and a stream of document
    /// totals in strictly ascending document ID order.
    pub fn from_vocabulary(
        vocabulary: CountTableVocabulary,
        key: CountTableKey,
        patterns: Vec<String>,
        schemas: Vec<GroupSchema>,
        documents: impl IntoIterator<Item = std::io::Result<DocumentTotals>>,
    ) -> Result<Self, CountTableError> {
        if u32::try_from(patterns.len()).is_err() {
            return Err(writer_error("more than 2^32-1 patterns"));
        }
        let CountTableVocabulary {
            offsets,
            text,
            staging,
            destination,
        } = vocabulary;
        let values = cast::<u64>(offsets.as_ref(), VALUE_OFFSETS)?.len() as u64 - 1;
        let value_bytes = text.as_deref().unwrap_or_default().len() as u64;
        let staging_path = &staging.path;
        let mut ids = Staged::create(staging_path, DOCUMENT_IDS)?;
        let mut sentences = Staged::create(staging_path, DOCUMENT_SENTENCES)?;
        let mut tokens = Staged::create(staging_path, DOCUMENT_TOKENS)?;
        let mut pairs = Staged::create(staging_path, DOCUMENT_PAIR_OFFSETS)?;
        pairs.u64(0)?;
        let mut previous = None;
        let mut document_count = 0u32;
        for document in documents {
            let document = document?;
            document_count = document_count
                .checked_add(1)
                .ok_or_else(|| writer_error("more than 2^32-1 documents"))?;
            if previous.is_some_and(|id| id >= document.document_id) {
                return Err(writer_error("document IDs are not strictly ascending"));
            }
            previous = Some(document.document_id);
            ids.u64(document.document_id)?;
            sentences.u64(document.sentences)?;
            tokens.u64(document.tokens)?;
            pairs.u64(0)?;
        }
        let document_ids = map_file(&File::open(ids.finish()?)?)?;
        sentences.finish()?;
        tokens.finish()?;
        let documents = u64::from(document_count);
        let pairs = OpenOptions::new()
            .read(true)
            .write(true)
            .open(pairs.finish()?)?;
        // SAFETY: only this writer accesses the private, zero-initialized offsets file.
        let document_pairs = unsafe { MmapMut::map_mut(&pairs)? };
        let mut streams = Streams {
            document_pairs,
            entry_keys: Staged::create(staging_path, ENTRY_KEYS)?,
            entry_key_offsets: Staged::create(staging_path, ENTRY_KEY_OFFSETS)?,
            entry_pair_offsets: Staged::create(staging_path, ENTRY_PAIR_OFFSETS)?,
            pair_documents: Staged::create(staging_path, PAIR_DOCUMENTS)?,
            pair_counts: Staged::create(staging_path, PAIR_COUNTS)?,
            entry_sentence_offsets: Staged::create(staging_path, ENTRY_SENTENCE_OFFSETS)?,
            entry_sentences: Staged::create(staging_path, ENTRY_SENTENCES)?,
            entry_sentence_counts: Staged::create(staging_path, ENTRY_SENTENCE_COUNTS)?,
            entry_totals: Staged::create(staging_path, ENTRY_TOTALS_SCRATCH)?,
        };
        streams.entry_key_offsets.u64(0)?;
        streams.entry_pair_offsets.u64(0)?;
        streams.entry_sentence_offsets.u64(0)?;
        Ok(Self {
            streams: Some(streams),
            current_pattern: None,
            staging,
            destination,
            key,
            patterns: patterns
                .into_iter()
                .map(|name| PatternHeader {
                    name,
                    entries: [0, 0],
                })
                .collect(),
            schemas,
            values,
            value_bytes,
            documents,
            document_ids,
            entries: 0,
            key_words: 0,
            pairs: 0,
            sentences: 0,
            document_patterns: 0,
            open: None,
            last_key: None,
            pool: None,
            temp_budget: Arc::new(TempBudget::new(u64::MAX)),
        })
    }

    /// Runs ranking work during [`Self::finish`] on `pool` instead of Rayon's global pool.
    #[must_use]
    pub fn with_pool(mut self, pool: Arc<rayon::ThreadPool>) -> Self {
        self.pool = Some(pool);
        self
    }

    /// Limits transpose scratch. When the budget cannot hold the buckets, the
    /// writer rescans the entry-major pairs for each output window.
    #[must_use]
    pub fn with_temp_budget(mut self, budget: Arc<TempBudget>) -> Self {
        self.temp_budget = budget;
        self
    }

    fn streams(&mut self) -> Result<&mut Streams, CountTableError> {
        self.streams
            .as_mut()
            .ok_or_else(|| writer_error("writer already finished"))
    }

    /// Resolves an admitted document's ID without retaining a second document index.
    pub fn document_index(&self, id: u64) -> Result<u32, CountTableError> {
        let ids = cast::<u64>(self.document_ids.as_ref(), DOCUMENT_IDS)?;
        // The ID column can have gaps when the scan skipped documents.
        if let Some(first) = ids.first()
            && let Some(index) = id.checked_sub(*first).and_then(|n| usize::try_from(n).ok())
            && ids.get(index) == Some(&id)
        {
            return Ok(index as u32);
        }
        ids.binary_search(&id)
            .map(|index| index as u32)
            .map_err(|_| writer_error("document ID is absent from the table"))
    }

    fn skip_patterns(&mut self, before: usize) {
        let first = self.current_pattern.map_or(0, |current| current + 1);
        for skipped in first..before {
            self.patterns[skipped].entries = [self.entries, self.entries];
        }
    }

    /// Starts the next entry. Entries arrive grouped by ascending pattern
    /// index, and within a pattern strictly ascending in key order: surfaces,
    /// units and terms by value, then keys by schema and fields, a scalar
    /// field before a list.
    ///
    /// `words` encodes the key after its schema: one value rank for a surface,
    /// unit or term; one rank per field for a key; and for a lexical key, per
    /// field `0, rank` for a scalar or `n + 1` followed by `n` ranks for a list.
    pub fn begin_entry(
        &mut self,
        pattern: usize,
        schema: u32,
        words: &[u32],
    ) -> Result<(), CountTableError> {
        self.close_entry()?;
        let current = self.current_pattern;
        if pattern >= self.patterns.len() || current.is_some_and(|current| pattern < current) {
            return Err(writer_error(format!(
                "entry for pattern {pattern} is out of order"
            )));
        }
        let shape = self
            .schemas
            .get(schema as usize)
            .ok_or_else(|| writer_error(format!("schema {schema} is undeclared")))?;
        if key_payload_len(shape, words, self.values) != Some(words.len()) {
            return Err(writer_error(format!(
                "key words do not form a key of schema {schema}"
            )));
        }
        if u32::try_from(self.entries).is_err() {
            return Err(writer_error("more than 2^32-1 entries"));
        }
        if current == Some(pattern)
            && self.last_key.as_ref().is_some_and(|(last, last_words)| {
                entry_order(&self.schemas, *last, last_words)
                    >= entry_order(&self.schemas, schema, words)
            })
        {
            return Err(writer_error(format!(
                "entries of pattern {pattern} are not in key order"
            )));
        }
        if current != Some(pattern) {
            self.skip_patterns(pattern + 1);
            self.current_pattern = Some(pattern);
        }
        self.last_key = Some((schema, words.to_vec()));
        self.patterns[pattern].entries[1] = self.entries + 1;
        self.key_words += 1 + words.len() as u64;
        let key_words = self.key_words;
        let streams = self.streams()?;
        streams.entry_keys.u32(schema)?;
        for word in words {
            streams.entry_keys.u32(*word)?;
        }
        streams.entry_key_offsets.u64(key_words)?;
        self.entries += 1;
        self.open = Some(OpenEntry {
            pair: None,
            last_sentence: None,
            total: 0,
        });
        Ok(())
    }

    /// Adds the open entry's `count` occurrences in `sentence`, a corpus
    /// sentence ordinal, of `document`, given as its index in the `documents`
    /// passed to [`Self::create`]. Sentences arrive strictly ascending, so a
    /// document's sentences are consecutive.
    pub fn add_sentence(
        &mut self,
        document: u32,
        sentence: u64,
        count: u64,
    ) -> Result<(), CountTableError> {
        let documents = self.documents;
        let open = self
            .open
            .as_mut()
            .ok_or_else(|| writer_error("sentence before any entry"))?;
        if open.last_sentence.is_some_and(|last| sentence <= last) {
            return Err(writer_error("sentences of an entry are not ascending"));
        }
        let sentence32 = u32::try_from(sentence)
            .map_err(|_| writer_error(format!("sentence {sentence} is beyond 2^32-1")))?;
        if count == 0 {
            return Err(writer_error("sentence count is zero"));
        }
        let count32 = u32::try_from(count)
            .map_err(|_| writer_error(format!("sentence count {count} is beyond 2^32-1")))?;
        if u64::from(document) >= documents {
            return Err(writer_error(format!("document {document} is undeclared")));
        }
        let finished = match open.pair {
            Some((current, _)) if document < current => {
                return Err(writer_error("documents of an entry are not ascending"));
            }
            Some((current, pending)) if document == current => {
                let pending = pending
                    .checked_add(count)
                    .ok_or_else(|| writer_error("document count overflow"))?;
                open.pair = Some((current, pending));
                None
            }
            pending => {
                open.pair = Some((document, count));
                pending
            }
        };
        open.last_sentence = Some(sentence);
        open.total = open
            .total
            .checked_add(count)
            .ok_or_else(|| writer_error("entry total overflow"))?;
        if let Some((document, count)) = finished {
            self.write_pair(document, count)?;
        }
        self.sentences += 1;
        let streams = self.streams()?;
        streams.entry_sentences.u32(sentence32)?;
        streams.entry_sentence_counts.u32(count32)
    }

    fn write_pair(&mut self, document: u32, count: u64) -> Result<(), CountTableError> {
        let count = u32::try_from(count)
            .map_err(|_| writer_error(format!("pair count {count} is beyond 2^32-1")))?;
        let streams = self.streams()?;
        streams.pair_documents.u32(document)?;
        streams.pair_counts.u32(count)?;
        pair_offsets(&mut streams.document_pairs)?[document as usize + 1] += 1;
        self.pairs += 1;
        Ok(())
    }

    fn close_entry(&mut self) -> Result<(), CountTableError> {
        if let Some(open) = self.open.take() {
            let Some((document, count)) = open.pair else {
                return Err(writer_error("entry without a sentence"));
            };
            self.write_pair(document, count)?;
            let (pairs, sentences) = (self.pairs, self.sentences);
            let streams = self.streams()?;
            streams.entry_totals.u64(open.total)?;
            streams.entry_pair_offsets.u64(pairs)?;
            streams.entry_sentence_offsets.u64(sentences)?;
        }
        Ok(())
    }

    /// Writes the count order, the document-major copy and the header into
    /// the staging directory. Once `cancellation` is raised this fails with
    /// [`CountTableError::Cancelled`] within a bounded amount of work, and
    /// the staging directory is removed.
    pub fn finish(
        self,
        cancellation: &CancellationFlag,
    ) -> Result<StagedCountTable, CountTableError> {
        self.finish_with_window_pairs(cancellation, DOCUMENT_MAJOR_WINDOW_BYTES / 8)
    }

    fn finish_with_window_pairs(
        mut self,
        cancellation: &CancellationFlag,
        window_pairs: usize,
    ) -> Result<StagedCountTable, CountTableError> {
        self.close_entry()?;
        self.skip_patterns(self.patterns.len());
        let streams = self
            .streams
            .take()
            .ok_or_else(|| writer_error("writer already finished"))?;
        for file in [
            streams.entry_keys,
            streams.entry_key_offsets,
            streams.entry_pair_offsets,
            streams.pair_documents,
            streams.pair_counts,
            streams.entry_sentence_offsets,
            streams.entry_sentences,
            streams.entry_sentence_counts,
            streams.entry_totals,
        ] {
            file.finish()?;
        }
        pause_for_test("ranking", cancellation);
        check_cancellation(cancellation)?;
        self.write_ranking(cancellation)?;
        pause_for_test("transpose", cancellation);
        self.write_document_major(cancellation, window_pairs, streams.document_pairs)?;
        check_cancellation(cancellation)?;
        let header = Header {
            format: COUNT_TABLE_FORMAT.to_owned(),
            version: COUNT_TABLE_VERSION,
            key: self.key.clone(),
            patterns: self.patterns.clone(),
            schemas: self.schemas.clone(),
            values: self.values,
            value_bytes: self.value_bytes,
            entries: self.entries,
            key_words: self.key_words,
            pairs: self.pairs,
            sentences: self.sentences,
            documents: self.documents,
            document_patterns: self.document_patterns,
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.staging.path.join(HEADER))?;
        serde_json::to_writer_pretty(&mut file, &header)?;
        file.sync_all()?;
        Ok(StagedCountTable {
            staging: self.staging,
            destination: self.destination,
            stats: CountTableStats {
                entries: self.entries,
                pairs: self.pairs,
                documents: self.documents,
                values: self.values,
                bytes: 0,
            },
        })
    }

    fn write_ranking(&self, cancellation: &CancellationFlag) -> Result<(), CountTableError> {
        let totals_file = File::open(self.staging.path.join(ENTRY_TOTALS_SCRATCH))?;
        let totals_map = map_file(&totals_file)?;
        let totals: &[u64] = cast(totals_map.as_ref(), ENTRY_TOTALS_SCRATCH)?;
        let ranked_file = sized_file(&self.staging.path.join(RANKED_ENTRIES), self.entries * 4)?;
        if self.entries > 0 {
            // SAFETY: the file was created by this writer in its private
            // staging directory and nothing else maps or truncates it.
            let mut ranked_map = unsafe { MmapMut::map_mut(&ranked_file)? };
            let ranked: &mut [u32] = bytemuck::try_cast_slice_mut(&mut ranked_map[..])
                .map_err(|error| writer_error(format!("ranked entries: {error}")))?;
            crate::in_pool(self.pool.as_deref(), || -> Result<(), CountTableError> {
                ranked
                    .par_iter_mut()
                    .enumerate()
                    .for_each(|(entry, slot)| *slot = entry as u32);
                for pattern in &self.patterns {
                    check_cancellation(cancellation)?;
                    let [start, end] = pattern.entries;
                    ranked[start as usize..end as usize].par_sort_unstable_by(|left, right| {
                        totals[*right as usize]
                            .cmp(&totals[*left as usize])
                            .then(left.cmp(right))
                    });
                }
                Ok(())
            })?;
            let mut ranked_totals = Staged::create(&self.staging.path, RANKED_TOTALS)?;
            for chunk in ranked.chunks(CANCELLATION_INTERVAL) {
                check_cancellation(cancellation)?;
                for entry in chunk {
                    ranked_totals.u64(totals[*entry as usize])?;
                }
            }
            ranked_totals.finish()?;
            ranked_map.flush()?;
        } else {
            Staged::create(&self.staging.path, RANKED_TOTALS)?.finish()?;
        }
        ranked_file.sync_all()?;
        drop(totals_map);
        fs::remove_file(self.staging.path.join(ENTRY_TOTALS_SCRATCH))?;
        Ok(())
    }

    fn write_document_major(
        &mut self,
        cancellation: &CancellationFlag,
        window_pairs: usize,
        mut document_pairs: MmapMut,
    ) -> Result<(), CountTableError> {
        let offsets = pair_offsets(&mut document_pairs)?;
        for index in 1..offsets.len() {
            if index.is_multiple_of(CANCELLATION_INTERVAL) {
                check_cancellation(cancellation)?;
            }
            offsets[index] += offsets[index - 1];
        }
        let entries_file = sized_file(&self.staging.path.join(DOCUMENT_ENTRIES), self.pairs * 4)?;
        let counts_file = sized_file(&self.staging.path.join(DOCUMENT_COUNTS), self.pairs * 4)?;
        if self.pairs > 0 {
            self.transpose_document_pairs(
                offsets,
                &entries_file,
                &counts_file,
                cancellation,
                window_pairs,
            )?;
            let (entries_map, counts_map) = (map_file(&entries_file)?, map_file(&counts_file)?);
            let out_entries: &[u32] = cast(entries_map.as_ref(), DOCUMENT_ENTRIES)?;
            let out_counts: &[u32] = cast(counts_map.as_ref(), DOCUMENT_COUNTS)?;
            self.write_document_patterns(offsets, out_entries, out_counts, cancellation)?;
        } else {
            self.write_document_patterns(offsets, &[], &[], cancellation)?;
        }
        document_pairs.flush()?;
        entries_file.sync_all()?;
        counts_file.sync_all()?;
        Ok(())
    }

    fn transpose_document_pairs(
        &self,
        cursor: &mut [u64],
        entries_file: &File,
        counts_file: &File,
        cancellation: &CancellationFlag,
        window_pairs: usize,
    ) -> Result<(), CountTableError> {
        let (entry_offsets_map, documents_map, counts_map) = (
            map_file(&File::open(self.staging.path.join(ENTRY_PAIR_OFFSETS))?)?,
            map_file(&File::open(self.staging.path.join(PAIR_DOCUMENTS))?)?,
            map_file(&File::open(self.staging.path.join(PAIR_COUNTS))?)?,
        );
        let input = EntryMajorPairs {
            offsets: cast(entry_offsets_map.as_ref(), ENTRY_PAIR_OFFSETS)?,
            documents: cast(documents_map.as_ref(), PAIR_DOCUMENTS)?,
            counts: cast(counts_map.as_ref(), PAIR_COUNTS)?,
        };
        let output = DocumentMajorWindows {
            entries_file,
            counts_file,
            pairs: self.pairs,
            window_pairs,
        };
        let windows_per_pass = TRANSPOSE_WINDOWS_PER_PASS as u64;
        let pairs_per_pass = window_pairs as u64 * windows_per_pass;
        let windows = self.pairs.div_ceil(window_pairs as u64);
        let passes = windows.div_ceil(windows_per_pass);
        let avoided_scan_bytes =
            (windows - passes).saturating_mul(self.entries * 8 + self.pairs * 4);
        let bucket_row_bytes = std::mem::size_of::<[u32; 3]>() as u64;
        let bucket_io_bytes = self.pairs.saturating_mul(bucket_row_bytes * 2);
        // Each pair assigned to this pass occupies one (slot, entry, count) row.
        let scratch_bytes = self.pairs.min(pairs_per_pass) * bucket_row_bytes;
        let reservation = (avoided_scan_bytes > bucket_io_bytes)
            .then(|| self.temp_budget.try_reserve(scratch_bytes).ok())
            .flatten();
        let Some(_scratch) = reservation else {
            for first_pair in (0..self.pairs).step_by(window_pairs) {
                check_cancellation(cancellation)?;
                output.write(first_pair, |entries, counts| {
                    input.visit(cursor, cancellation, |at, entry, pair| {
                        if let Some(index) = at.checked_sub(first_pair)
                            && index < entries.len() as u64
                        {
                            entries[index as usize] = entry;
                            counts[index as usize] = input.counts[pair];
                        }
                        Ok(())
                    })
                })?;
            }
            return Ok(());
        };

        let mut read_buffer = vec![[0u32; 3]; TRANSPOSE_BUCKET_BUFFER_ROWS];
        for first_pair in (0..self.pairs).step_by(pairs_per_pass as usize) {
            check_cancellation(cancellation)?;
            let end_pair = self.pairs.min(first_pair + pairs_per_pass);
            let bucket_count = (end_pair - first_pair).div_ceil(window_pairs as u64);
            let mut buckets = (0..bucket_count)
                .map(|_| {
                    Ok(BufWriter::with_capacity(
                        std::mem::size_of_val(read_buffer.as_slice()),
                        tempfile::tempfile_in(&self.staging.path)?,
                    ))
                })
                .collect::<Result<Vec<_>, std::io::Error>>()?;
            input.visit(cursor, cancellation, |at, entry, pair| {
                if (first_pair..end_pair).contains(&at) {
                    let offset = at - first_pair;
                    let bucket = (offset / window_pairs as u64) as usize;
                    let slot = (offset % window_pairs as u64) as u32;
                    buckets[bucket].write_all(bytemuck::bytes_of(&[
                        slot,
                        entry,
                        input.counts[pair],
                    ]))?;
                }
                Ok(())
            })?;
            for (index, bucket) in buckets.into_iter().enumerate() {
                check_cancellation(cancellation)?;
                let mut bucket = bucket
                    .into_inner()
                    .map_err(std::io::IntoInnerError::into_error)?;
                bucket.rewind()?;
                output.write(
                    first_pair + index as u64 * window_pairs as u64,
                    |entries, counts| {
                        for base in (0..entries.len()).step_by(read_buffer.len()) {
                            check_cancellation(cancellation)?;
                            let chunk = (entries.len() - base).min(read_buffer.len());
                            let records = &mut read_buffer[..chunk];
                            bucket.read_exact(bytemuck::cast_slice_mut(records))?;
                            for &[slot, entry, count] in records.iter() {
                                entries[slot as usize] = entry;
                                counts[slot as usize] = count;
                            }
                        }
                        Ok(())
                    },
                )?;
            }
        }
        Ok(())
    }

    fn write_document_patterns(
        &mut self,
        pair_offsets: &[u64],
        entries: &[u32],
        counts: &[u32],
        cancellation: &CancellationFlag,
    ) -> Result<(), CountTableError> {
        let mut patterns = Staged::create(&self.staging.path, DOCUMENT_PATTERNS)?;
        let mut totals = Staged::create(&self.staging.path, DOCUMENT_PATTERN_COUNTS)?;
        let mut offsets = Staged::create(&self.staging.path, DOCUMENT_PATTERN_OFFSETS)?;
        let mut rows = 0u64;
        offsets.u64(0)?;
        for (document, range) in pair_offsets.windows(2).enumerate() {
            if document % CANCELLATION_INTERVAL == 0 {
                check_cancellation(cancellation)?;
            }
            let (mut at, end) = (range[0] as usize, range[1] as usize);
            while at < end {
                let pattern = self
                    .patterns
                    .partition_point(|pattern| pattern.entries[1] <= u64::from(entries[at]));
                let pattern_end = self.patterns[pattern].entries[1];
                let mut total = 0u64;
                while at < end && u64::from(entries[at]) < pattern_end {
                    total += u64::from(counts[at]);
                    at += 1;
                }
                patterns.u32(pattern as u32)?;
                totals.u64(total)?;
                rows += 1;
            }
            offsets.u64(rows)?;
        }
        patterns.finish()?;
        totals.finish()?;
        offsets.finish()?;
        self.document_patterns = rows;
        Ok(())
    }
}

fn pair_offsets(bytes: &mut [u8]) -> Result<&mut [u64], CountTableError> {
    bytemuck::try_cast_slice_mut(bytes)
        .map_err(|error| writer_error(format!("document pair offsets: {error}")))
}

struct EntryMajorPairs<'a> {
    offsets: &'a [u64],
    documents: &'a [u32],
    counts: &'a [u32],
}

impl EntryMajorPairs<'_> {
    fn visit(
        &self,
        cursor: &mut [u64],
        cancellation: &CancellationFlag,
        mut write: impl FnMut(u64, u32, usize) -> Result<(), CountTableError>,
    ) -> Result<(), CountTableError> {
        for (entry, range) in self.offsets.windows(2).enumerate() {
            if entry.is_multiple_of(CANCELLATION_INTERVAL) {
                check_cancellation(cancellation)?;
            }
            let start = range[0] as usize;
            let end = range[1] as usize;
            for (offset, &document) in self.documents[start..end].iter().enumerate() {
                let document = document as usize;
                let at = cursor[document];
                cursor[document] += 1;
                write(at, entry as u32, start + offset)?;
            }
        }
        // Each cursor has advanced to the next document's start. Restore
        // the offset table for the next pass and for final publication.
        cursor.rotate_right(1);
        cursor[0] = 0;
        Ok(())
    }
}

struct DocumentMajorWindows<'a> {
    entries_file: &'a File,
    counts_file: &'a File,
    pairs: u64,
    window_pairs: usize,
}

impl DocumentMajorWindows<'_> {
    fn write(
        &self,
        first_pair: u64,
        fill: impl FnOnce(&mut [u32], &mut [u32]) -> Result<(), CountTableError>,
    ) -> Result<(), CountTableError> {
        let pairs = (self.pairs - first_pair).min(self.window_pairs as u64) as usize;
        let mut options = MmapOptions::new();
        options.offset(first_pair * 4).len(pairs * 4);
        // SAFETY: both files belong to this writer's private staging
        // directory. Only this window is mapped for writing.
        let (mut entries_map, mut counts_map) = unsafe {
            (
                options.map_mut(self.entries_file)?,
                options.map_mut(self.counts_file)?,
            )
        };
        let entries = bytemuck::try_cast_slice_mut(&mut entries_map[..])
            .map_err(|error| writer_error(format!("document entries: {error}")))?;
        let counts = bytemuck::try_cast_slice_mut(&mut counts_map[..])
            .map_err(|error| writer_error(format!("document counts: {error}")))?;
        fill(entries, counts)?;
        entries_map.flush()?;
        counts_map.flush()?;
        Ok(())
    }
}

/// A complete table in its staging directory, not yet visible at its
/// destination. Dropping it removes the staging directory.
pub struct StagedCountTable {
    staging: StagingDirectory,
    destination: PathBuf,
    stats: CountTableStats,
}

impl StagedCountTable {
    /// Publishes the staged table using [`crate::rename_noreplace`]'s destination checks and filesystem fallback.
    pub fn publish(mut self) -> Result<CountTableStats, CountTableError> {
        self.stats.bytes = sidecar::publish(&mut self.staging, &self.destination)?;
        Ok(self.stats)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CountTableStats {
    pub entries: u64,
    pub pairs: u64,
    pub documents: u64,
    pub values: u64,
    /// Total size of published files, including the header.
    pub bytes: u64,
}

fn sized_file(path: &Path, bytes: u64) -> Result<File, CountTableError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)?;
    file.set_len(bytes)?;
    Ok(file)
}

fn map_file(file: &File) -> Result<Option<Mmap>, CountTableError> {
    if file.metadata()?.len() == 0 {
        return Ok(None);
    }
    // SAFETY: published tables are immutable. Private staging components are
    // mapped for reading only after their writers have finished.
    Ok(Some(unsafe { Mmap::map(file)? }))
}

fn cast<'a, T: bytemuck::Pod>(
    map: Option<&'a Mmap>,
    name: &str,
) -> Result<&'a [T], CountTableError> {
    match map {
        None => Ok(&[]),
        Some(map) => {
            bytemuck::try_cast_slice(&map[..]).map_err(|error| corrupt(format!("{name}: {error}")))
        }
    }
}

struct Section {
    map: Option<Mmap>,
    name: &'static str,
}

pub struct CountTable {
    path: PathBuf,
    header: Header,
    value_offsets: Section,
    values: Section,
    entry_key_offsets: Section,
    entry_keys: Section,
    entry_pair_offsets: Section,
    pair_documents: Section,
    pair_counts: Section,
    entry_sentence_offsets: Section,
    entry_sentences: Section,
    entry_sentence_counts: Section,
    ranked_entries: Section,
    ranked_totals: Section,
    document_pair_offsets: Section,
    document_entries: Section,
    document_counts: Section,
    document_pattern_offsets: Section,
    document_patterns: Section,
    document_pattern_counts: Section,
    document_ids: crate::mapped_index::U64Index,
    document_sentences: crate::mapped_index::U64Index,
    document_tokens: crate::mapped_index::U64Index,
    instance: u64,
    pool: Option<Arc<rayon::ThreadPool>>,
}

/// A count table whose document-pattern rows were checked against its entry counts.
pub struct VerifiedCountTable(CountTable);

impl std::ops::Deref for VerifiedCountTable {
    type Target = CountTable;

    fn deref(&self) -> &CountTable {
        &self.0
    }
}

impl VerifiedCountTable {
    /// Counts one pattern across the admitted documents.
    ///
    /// # Errors
    ///
    /// Rejects a foreign mask, an unknown pattern, a read error or a cancelled query.
    pub fn pattern_total(
        &self,
        pattern: usize,
        mask: &DocumentMask,
        cancellation: &CancellationFlag,
    ) -> Result<PatternTotal, CountTableError> {
        selected_total(
            pattern,
            self.masked_pattern_counts(pattern, mask)?,
            cancellation,
        )
    }

    /// One count per document in table order. A document outside the mask
    /// or without occurrences contributes `None`.
    ///
    /// # Errors
    ///
    /// Rejects a foreign mask, an unknown pattern or a read error.
    pub fn masked_pattern_counts<'a>(
        &'a self,
        pattern: usize,
        mask: &'a DocumentMask,
    ) -> Result<impl ExactSizeIterator<Item = Option<u64>> + 'a, CountTableError> {
        if mask.table != self.instance {
            return Err(corrupt("mask was built for a different table"));
        }
        if pattern >= self.header.patterns.len() {
            return Err(corrupt("pattern out of range"));
        }
        let offsets = self.u64s(&self.document_pattern_offsets)?;
        let patterns = self.u32s(&self.document_patterns)?;
        let counts = self.u64s(&self.document_pattern_counts)?;
        let width = self.header.patterns.len();
        Ok(mask
            .admitted
            .iter()
            .enumerate()
            .map(move |(document, &admit)| {
                if !admit {
                    return None;
                }
                let start = offsets[document] as usize;
                let end = offsets[document + 1] as usize;
                // Verification proves each row is a sorted subset of the catalog.
                let index = match end - start {
                    1 => return (patterns[start] as usize == pattern).then(|| counts[start]),
                    n if n == width => pattern,
                    _ => patterns[start..end].binary_search(&(pattern as u32)).ok()?,
                };
                Some(counts[start + index])
            }))
    }
}

fn selected_total(
    pattern: usize,
    mut rows: impl ExactSizeIterator<Item = Option<u64>>,
    cancellation: &CancellationFlag,
) -> Result<PatternTotal, CountTableError> {
    let mut total = PatternTotal {
        pattern,
        occurrences: 0,
        works: 0,
    };
    while rows.len() != 0 {
        check_cancellation(cancellation)?;
        for count in rows.by_ref().take(1024).flatten() {
            total.occurrences = checked_sum(total.occurrences, count, "document pattern counts")?;
            total.works += 1;
        }
    }
    check_cancellation(cancellation)?;
    Ok(total)
}

static NEXT_INSTANCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The documents a query admits, indexed like the table's documents. Only
/// the table that built it reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentMask {
    admitted: Vec<bool>,
    table: u64,
}

impl DocumentMask {
    /// Whether the document at `index` of [`CountTable::document_ids`] is
    /// admitted.
    #[must_use]
    pub fn admits(&self, index: usize) -> bool {
        self.admitted.get(index).copied().unwrap_or(false)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopRow {
    pub entry: u32,
    pub count: u64,
    /// Admitted documents with at least one occurrence of the entry.
    pub works: u64,
}

/// One pattern's occurrences under a mask, summed over all of its entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PatternTotal {
    pub pattern: usize,
    pub occurrences: u64,
    /// Admitted documents with at least one occurrence of any entry.
    pub works: u64,
}

/// One pattern's rows, by descending count and then entry order, which is
/// the order and ranking of `ling summarize`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatternTop {
    pub pattern: usize,
    pub rows: Vec<TopRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopResult {
    pub patterns: Vec<PatternTop>,
    pub documents_admitted: u64,
    pub sentences_admitted: u64,
    pub tokens_admitted: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admission {
    pub documents_admitted: u64,
    pub sentences_admitted: u64,
    pub tokens_admitted: u64,
}

/// One value slot's admitted documents and the counts summed over them, from
/// [`CountTable::value_counts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValueCount {
    pub admission: Admission,
    pub count: u64,
    /// Admitted documents with a nonzero count.
    pub works: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct RowOrder {
    inverted_count: u64,
    entry: u32,
    works: u64,
}

/// The rows of [`CountTable::rows`]: `(pattern, row)` pairs.
pub struct TableRows<'a> {
    table: &'a CountTable,
    mask: &'a DocumentMask,
    policy: SpillPolicy,
    budget: Arc<TempBudget>,
    admission: Admission,
    next_pattern: usize,
    current: Option<(usize, SortedDrain<RowOrder>)>,
    failed: bool,
}

impl TableRows<'_> {
    pub fn admission(&self) -> Admission {
        self.admission
    }
}

impl Iterator for TableRows<'_> {
    type Item = Result<(usize, TopRow), CountTableError>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.failed {
            if let Some((pattern, drain)) = self.current.as_mut() {
                match drain.next_entry() {
                    Ok(Some((row, _))) => {
                        return Some(Ok((
                            *pattern,
                            TopRow {
                                entry: row.entry,
                                count: u64::MAX - row.inverted_count,
                                works: row.works,
                            },
                        )));
                    }
                    Ok(None) => self.current = None,
                    Err(error) => {
                        self.failed = true;
                        return Some(Err(error.into()));
                    }
                }
            }
            let pattern = self.next_pattern;
            if pattern >= self.table.header.patterns.len() {
                return None;
            }
            self.next_pattern += 1;
            match self.table.pattern_rows(
                pattern,
                self.mask,
                self.policy,
                &self.budget,
                &CancellationFlag::new(),
            ) {
                Ok(drain) => self.current = Some((pattern, drain)),
                Err(error) => {
                    self.failed = true;
                    return Some(Err(error));
                }
            }
        }
        None
    }
}

impl CountTable {
    /// Runs parallel table queries on `pool` instead of Rayon's global pool.
    #[must_use]
    pub fn with_pool(mut self, pool: Arc<rayon::ThreadPool>) -> Self {
        self.pool = Some(pool);
        self
    }

    /// Opens the table at `path` and rejects it unless its key equals
    /// `expected`. Checks the format version and every section's length; the
    /// contents are checked by [`Self::verify`].
    ///
    /// Rejects a directory named as an interrupted `corpus prune` leaves it,
    /// which [`crate::prune_leftovers`] reports.
    pub fn open(path: &Path, expected: &CountTableKey) -> Result<Self, CountTableError> {
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(crate::siblings::pruned_name)
            .is_some()
        {
            return Err(CountTableError::PruneLeftover(path.to_path_buf()));
        }
        let header = read_header(path)?;
        sidecar::check_key(path, expected.fields(), header.key.fields())?;
        for (name, count, maximum) in [
            ("values", header.values, u64::from(u32::MAX)),
            ("entries", header.entries, u64::from(u32::MAX) + 1),
            ("documents", header.documents, u64::from(u32::MAX)),
            (
                "patterns",
                header.patterns.len() as u64,
                u64::from(u32::MAX),
            ),
        ] {
            if count > maximum {
                return Err(corrupt(format!(
                    "{name} exceeds the format limit of {maximum}"
                )));
            }
        }
        let array_bytes = |name: &str, count: u64, sentinel: bool, width: u64| {
            count
                .checked_add(u64::from(sentinel))
                .and_then(|count| count.checked_mul(width))
                .filter(|bytes| *bytes <= isize::MAX as u64)
                .ok_or_else(|| corrupt(format!("{name} dimensions exceed the addressable size")))
        };
        let section = |name: &'static str, bytes: u64| -> Result<Section, CountTableError> {
            if bytes > isize::MAX as u64 {
                return Err(corrupt(format!("{name} exceeds the addressable size")));
            }
            let file = File::open(path.join(name))?;
            if file.metadata()?.len() != bytes {
                return Err(corrupt(format!("{name} is not {bytes} bytes")));
            }
            Ok(Section {
                map: map_file(&file)?,
                name,
            })
        };
        let small = |name: &'static str| {
            crate::mapped_index::U64Index::open(&path.join(name), header.documents).map_err(
                |error| {
                    if error.kind() == std::io::ErrorKind::InvalidData {
                        corrupt(error.to_string())
                    } else {
                        CountTableError::Io(error)
                    }
                },
            )
        };
        let table = Self {
            value_offsets: section(
                VALUE_OFFSETS,
                array_bytes(VALUE_OFFSETS, header.values, true, 8)?,
            )?,
            values: section(VALUES, header.value_bytes)?,
            entry_key_offsets: section(
                ENTRY_KEY_OFFSETS,
                array_bytes(ENTRY_KEY_OFFSETS, header.entries, true, 8)?,
            )?,
            entry_keys: section(
                ENTRY_KEYS,
                array_bytes(ENTRY_KEYS, header.key_words, false, 4)?,
            )?,
            entry_pair_offsets: section(
                ENTRY_PAIR_OFFSETS,
                array_bytes(ENTRY_PAIR_OFFSETS, header.entries, true, 8)?,
            )?,
            pair_documents: section(
                PAIR_DOCUMENTS,
                array_bytes(PAIR_DOCUMENTS, header.pairs, false, 4)?,
            )?,
            pair_counts: section(
                PAIR_COUNTS,
                array_bytes(PAIR_COUNTS, header.pairs, false, 4)?,
            )?,
            entry_sentence_offsets: section(
                ENTRY_SENTENCE_OFFSETS,
                array_bytes(ENTRY_SENTENCE_OFFSETS, header.entries, true, 8)?,
            )?,
            entry_sentences: section(
                ENTRY_SENTENCES,
                array_bytes(ENTRY_SENTENCES, header.sentences, false, 4)?,
            )?,
            entry_sentence_counts: section(
                ENTRY_SENTENCE_COUNTS,
                array_bytes(ENTRY_SENTENCE_COUNTS, header.sentences, false, 4)?,
            )?,
            ranked_entries: section(
                RANKED_ENTRIES,
                array_bytes(RANKED_ENTRIES, header.entries, false, 4)?,
            )?,
            ranked_totals: section(
                RANKED_TOTALS,
                array_bytes(RANKED_TOTALS, header.entries, false, 8)?,
            )?,
            document_pair_offsets: section(
                DOCUMENT_PAIR_OFFSETS,
                array_bytes(DOCUMENT_PAIR_OFFSETS, header.documents, true, 8)?,
            )?,
            document_entries: section(
                DOCUMENT_ENTRIES,
                array_bytes(DOCUMENT_ENTRIES, header.pairs, false, 4)?,
            )?,
            document_counts: section(
                DOCUMENT_COUNTS,
                array_bytes(DOCUMENT_COUNTS, header.pairs, false, 4)?,
            )?,
            document_pattern_offsets: section(
                DOCUMENT_PATTERN_OFFSETS,
                array_bytes(DOCUMENT_PATTERN_OFFSETS, header.documents, true, 8)?,
            )?,
            document_patterns: section(
                DOCUMENT_PATTERNS,
                array_bytes(DOCUMENT_PATTERNS, header.document_patterns, false, 4)?,
            )?,
            document_pattern_counts: section(
                DOCUMENT_PATTERN_COUNTS,
                array_bytes(DOCUMENT_PATTERN_COUNTS, header.document_patterns, false, 8)?,
            )?,
            document_ids: small(DOCUMENT_IDS)?,
            document_sentences: small(DOCUMENT_SENTENCES)?,
            document_tokens: small(DOCUMENT_TOKENS)?,
            instance: NEXT_INSTANCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            pool: None,
            path: path.to_path_buf(),
            header,
        };
        let mut next = 0;
        for pattern in &table.header.patterns {
            let [start, end] = pattern.entries;
            if start != next || end < start {
                return Err(corrupt("pattern entry ranges are not contiguous"));
            }
            next = end;
        }
        if next != table.header.entries {
            return Err(corrupt("pattern entry ranges do not cover the entries"));
        }
        Ok(table)
    }

    /// Deletes the table at `path` and returns its apparent size in bytes.
    ///
    /// Fails without deleting anything unless `path` is a directory rather
    /// than a symbolic link whose regular header reads and binds
    /// `analysis_identity`, and it has no [`Self::foreign_entries`]. The
    /// deletion follows [`crate::remove_realization`]'s two steps, and an
    /// interrupted one leaves a [`crate::PruneLeftover`] of kind
    /// [`crate::PruneLeftoverKind::CountTable`].
    pub fn remove(
        path: &Path,
        analysis_identity: &AnalysisIdentity,
    ) -> Result<u64, crate::CorpusError> {
        use crate::siblings::cannot_delete;
        crate::siblings::remove_in_two_steps(path, TABLE_LAYOUT, |at| {
            let metadata = fs::symlink_metadata(at)?;
            let header = fs::symlink_metadata(at.join(HEADER))?;
            if !metadata.is_dir() || !header.is_file() {
                return Err(cannot_delete(at, "not a count table directory"));
            }
            let key = read_header(at)
                .map_err(|error| cannot_delete(at, &error.to_string()))?
                .key;
            if key.analysis_identity != *analysis_identity {
                return Err(cannot_delete(
                    at,
                    "the table binds another analysis identity",
                ));
            }
            Ok(())
        })
    }

    /// The entries of the directory at `path` that are not components of the
    /// table its header describes, as [`crate::foreign_entries`] reports them
    /// for an artifact: without a header of this format, every entry.
    pub fn foreign_entries(path: &Path) -> Result<Vec<String>, crate::CorpusError> {
        crate::siblings::foreign_entries_in(path, TABLE_LAYOUT)
    }

    /// The key of the table at `path`, read from its header without opening
    /// its arrays.
    pub fn read_key(path: &Path) -> Result<CountTableKey, CountTableError> {
        Ok(read_header(path)?.key)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn key(&self) -> &CountTableKey {
        &self.header.key
    }

    /// Pattern names, indexed as [`PatternTop::pattern`].
    pub fn pattern_names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.header
            .patterns
            .iter()
            .map(|pattern| pattern.name.as_str())
    }

    /// Checks coverage after the caller has verified the table's binding and structure.
    ///
    /// # Errors
    ///
    /// Returns [`CountTableError::IncompleteCoverage`] if the sentence total or
    /// set of published pattern names differs from the bound inputs.
    pub fn verify_coverage(
        &self,
        artifact: &crate::CorpusArtifact,
        matcher: &CompiledCatalog,
    ) -> Result<(), CountTableError> {
        let sentences = self
            .document_sentences
            .iter()
            .try_fold(0u64, |total, &count| {
                checked_sum(total, count, "document sentences")
            })?;
        if sentences != artifact.sentence_count() {
            return Err(CountTableError::IncompleteCoverage { scope: "corpus" });
        }
        let mut remaining = self.pattern_names().collect::<BTreeSet<_>>();
        if !matcher.published_names().all(|name| remaining.remove(name)) || !remaining.is_empty() {
            return Err(CountTableError::IncompleteCoverage { scope: "catalog" });
        }
        Ok(())
    }

    /// Combined byte length of mapped sections and document indexes, excluding the header.
    pub fn mapped_bytes(&self) -> usize {
        [
            &self.value_offsets,
            &self.values,
            &self.entry_key_offsets,
            &self.entry_keys,
            &self.entry_pair_offsets,
            &self.pair_documents,
            &self.pair_counts,
            &self.entry_sentence_offsets,
            &self.entry_sentences,
            &self.entry_sentence_counts,
            &self.ranked_entries,
            &self.ranked_totals,
            &self.document_pair_offsets,
            &self.document_entries,
            &self.document_counts,
            &self.document_pattern_offsets,
            &self.document_patterns,
            &self.document_pattern_counts,
        ]
        .into_iter()
        .map(|section| section.map.as_ref().map_or(0, |map| map.len()))
        .fold(0, usize::saturating_add)
        .saturating_add(self.document_ids.len().saturating_mul(8))
        .saturating_add(self.document_sentences.len().saturating_mul(8))
        .saturating_add(self.document_tokens.len().saturating_mul(8))
    }

    pub fn entry_count(&self) -> u64 {
        self.header.entries
    }

    pub fn pair_count(&self) -> u64 {
        self.header.pairs
    }

    /// The document ID of each table document, ascending.
    pub fn document_ids(&self) -> &[u64] {
        &self.document_ids
    }

    /// Each table document's ID, sentences and tokens, in the order of
    /// [`Self::document_ids`].
    pub fn documents(&self) -> impl ExactSizeIterator<Item = DocumentTotals> + '_ {
        (0..self.document_ids.len()).map(|document| DocumentTotals {
            document_id: self.document_ids[document],
            sentences: self.document_sentences[document],
            tokens: self.document_tokens[document],
        })
    }

    pub fn mask(&self, mut admit: impl FnMut(u64) -> bool) -> DocumentMask {
        let Ok(mask) = self.try_mask(|_, id| Ok::<_, std::convert::Infallible>(admit(id)));
        mask
    }

    /// Visits each document in table order with its position and corpus ID.
    /// Positions index table columns. IDs identify documents in the source corpus.
    ///
    /// # Errors
    ///
    /// Stops at the first error from `admit` and discards the partial mask.
    pub fn try_mask<E>(
        &self,
        mut admit: impl FnMut(usize, u64) -> Result<bool, E>,
    ) -> Result<DocumentMask, E> {
        let mut admitted = Vec::with_capacity(self.document_ids.len());
        for (position, &id) in self.document_ids.iter().enumerate() {
            admitted.push(admit(position, id)?);
        }
        Ok(DocumentMask {
            admitted,
            table: self.instance,
        })
    }

    fn u32s<'a>(&'a self, section: &'a Section) -> Result<&'a [u32], CountTableError> {
        cast(section.map.as_ref(), section.name)
    }

    fn u64s<'a>(&'a self, section: &'a Section) -> Result<&'a [u64], CountTableError> {
        cast(section.map.as_ref(), section.name)
    }

    fn value(&self, rank: u32) -> Result<&str, CountTableError> {
        let offsets = self.u64s(&self.value_offsets)?;
        let start = *offsets
            .get(rank as usize)
            .ok_or_else(|| corrupt("value rank out of range"))?;
        let end = *offsets
            .get(rank as usize + 1)
            .ok_or_else(|| corrupt("value rank out of range"))?;
        let bytes = self
            .values
            .map
            .as_deref()
            .unwrap_or_default()
            .get(start as usize..end as usize)
            .ok_or_else(|| corrupt("value offsets out of range"))?;
        std::str::from_utf8(bytes).map_err(|_| corrupt("value is not UTF-8"))
    }

    /// The schemas entry keys name, in the order the writer declared them.
    pub fn schemas(&self) -> &[GroupSchema] {
        &self.header.schemas
    }

    pub fn group(&self, entry: u32) -> Result<Group<'_>, CountTableError> {
        self.bounded_group(entry, usize::MAX)
    }

    /// The schema and key words of `entry`.
    fn entry_key(&self, EntryId(entry): EntryId) -> Result<(u32, &[u32]), CountTableError> {
        let offsets = self.u64s(&self.entry_key_offsets)?;
        let (start, end) = (
            *offsets
                .get(entry as usize)
                .ok_or_else(|| corrupt("entry out of range"))?,
            *offsets
                .get(entry as usize + 1)
                .ok_or_else(|| corrupt("entry out of range"))?,
        );
        let words = self
            .u32s(&self.entry_keys)?
            .get(start as usize..end as usize)
            .ok_or_else(|| corrupt("entry key offsets out of range"))?;
        let (&schema, words) = words
            .split_first()
            .ok_or_else(|| corrupt("empty entry key"))?;
        Ok((schema, words))
    }

    /// The rank of `text` in the vocabulary, if the table has it.
    fn value_rank(&self, text: &str) -> Result<Option<u32>, CountTableError> {
        let (mut low, mut high) = (0u32, self.header.values as u32);
        while low < high {
            let middle = low + (high - low) / 2;
            match self.value(middle)?.cmp(text) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return Ok(Some(middle)),
            }
        }
        Ok(None)
    }

    /// The entry of pattern `pattern` whose group is `group`, if the table
    /// has one, found by binary search over the pattern's entries. A key
    /// whose fields are all scalars finds its entry in either key form.
    pub fn find_entry(
        &self,
        pattern: usize,
        group: &Group<'_>,
    ) -> Result<Option<u32>, CountTableError> {
        let schemas = &self.header.schemas;
        let schema_of = |kind: GroupKind, names: &[&str]| {
            schemas.iter().position(|schema| {
                schema.kind == kind
                    && schema.names.len() == names.len()
                    && schema.names.iter().zip(names).all(|(a, b)| a == b)
            })
        };
        let mut words = Vec::new();
        let schema = match group {
            Group::Surface(text) | Group::Unit(text) | Group::Term(text) => {
                let kind = match group {
                    Group::Surface(_) => GroupKind::Surface,
                    Group::Unit(_) => GroupKind::Unit,
                    _ => GroupKind::Term,
                };
                let Some(rank) = self.value_rank(text)? else {
                    return Ok(None);
                };
                words.push(rank);
                schema_of(kind, &[])
            }
            Group::Key(fields) => {
                let names = fields.iter().map(|(name, _)| *name).collect::<Vec<_>>();
                let scalar = fields
                    .iter()
                    .all(|(_, value)| matches!(value, FieldValue::Scalar(_)));
                let key = scalar.then(|| schema_of(GroupKind::Key, &names)).flatten();
                let schema = key.or_else(|| schema_of(GroupKind::LexicalKey, &names));
                for (_, value) in fields {
                    let texts = match value {
                        FieldValue::Scalar(text) => {
                            if key.is_none() {
                                words.push(0);
                            }
                            std::slice::from_ref(text)
                        }
                        FieldValue::List(texts) => {
                            words.push(
                                u32::try_from(texts.len() + 1)
                                    .map_err(|_| corrupt("list field exceeds u32"))?,
                            );
                            texts.as_slice()
                        }
                    };
                    for text in texts {
                        let Some(rank) = self.value_rank(text)? else {
                            return Ok(None);
                        };
                        words.push(rank);
                    }
                }
                schema
            }
        };
        let Some(schema) = schema.and_then(|schema| u32::try_from(schema).ok()) else {
            return Ok(None);
        };
        let target = entry_order(schemas, schema, &words)
            .ok_or_else(|| corrupt("entry key does not match its schema"))?;
        let range = self.pattern_range(pattern)?;
        let (mut low, mut high) = (range.start, range.end);
        while low < high {
            let middle = low + (high - low) / 2;
            let entry = u32::try_from(middle).map_err(|_| corrupt("entry out of range"))?;
            let (stored, stored_words) = self.entry_key(EntryId(entry))?;
            let order = entry_order(schemas, stored, stored_words)
                .ok_or_else(|| corrupt("entry key does not match its schema"))?;
            match order.cmp(&target) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => {
                    let same = schemas[stored as usize].names == schemas[schema as usize].names;
                    return Ok(same.then_some(entry));
                }
            }
        }
        Ok(None)
    }

    /// Decodes a group only when its encoded key has at most `max_values` words.
    pub fn bounded_group(
        &self,
        entry: u32,
        max_values: usize,
    ) -> Result<Group<'_>, CountTableError> {
        let offsets = self.u64s(&self.entry_key_offsets)?;
        let (start, end) = (
            *offsets
                .get(entry as usize)
                .ok_or_else(|| corrupt("entry out of range"))?,
            *offsets
                .get(entry as usize + 1)
                .ok_or_else(|| corrupt("entry out of range"))?,
        );
        if end
            .checked_sub(start)
            .ok_or_else(|| corrupt("entry key offsets decrease"))?
            > max_values as u64
        {
            return Err(CountTableError::GroupLimit(max_values));
        }
        let words = self
            .u32s(&self.entry_keys)?
            .get(start as usize..end as usize)
            .ok_or_else(|| corrupt("entry key offsets out of range"))?;
        let (&schema, words) = words
            .split_first()
            .ok_or_else(|| corrupt("empty entry key"))?;
        let shape = self
            .header
            .schemas
            .get(schema as usize)
            .ok_or_else(|| corrupt("entry key schema out of range"))?;
        if key_payload_len(shape, words, self.header.values) != Some(words.len()) {
            return Err(corrupt("entry key does not match its schema"));
        }
        Ok(match shape.kind {
            GroupKind::Surface => Group::Surface(self.value(words[0])?),
            GroupKind::Unit => Group::Unit(self.value(words[0])?),
            GroupKind::Term => Group::Term(self.value(words[0])?),
            GroupKind::Key => Group::Key(
                shape
                    .names
                    .iter()
                    .zip(words)
                    .map(|(name, rank)| Ok((name.as_str(), FieldValue::Scalar(self.value(*rank)?))))
                    .collect::<Result<_, CountTableError>>()?,
            ),
            GroupKind::LexicalKey => {
                let mut fields = Vec::with_capacity(shape.names.len());
                let mut at = 0usize;
                for name in &shape.names {
                    let marker = words[at];
                    if marker == 0 {
                        fields.push((
                            name.as_str(),
                            FieldValue::Scalar(self.value(words[at + 1])?),
                        ));
                        at += 2;
                    } else {
                        let width = marker as usize - 1;
                        let list = words[at + 1..at + 1 + width]
                            .iter()
                            .map(|rank| self.value(*rank))
                            .collect::<Result<_, _>>()?;
                        fields.push((name.as_str(), FieldValue::List(list)));
                        at += 1 + width;
                    }
                }
                Group::Key(fields)
            }
        })
    }

    /// Each pattern's `limit` highest-count entries under `mask`, or all of
    /// its entries with a nonzero count when it has fewer. [`Self::rows`]
    /// streams every entry instead.
    pub fn top(&self, mask: &DocumentMask, limit: usize) -> Result<TopResult, CountTableError> {
        self.top_with_crossover(mask, limit, DOCUMENT_MAJOR_PAIRS)
    }

    /// [`Self::top`], summing the admitted documents' pairs when they number
    /// at most `document_major_pairs` and scanning entries otherwise. The
    /// result does not depend on the crossover.
    pub fn top_with_crossover(
        &self,
        mask: &DocumentMask,
        limit: usize,
        document_major_pairs: u64,
    ) -> Result<TopResult, CountTableError> {
        let (admission, admitted_pairs) = self.admission(mask)?;
        let mut result = TopResult {
            patterns: Vec::with_capacity(self.header.patterns.len()),
            documents_admitted: admission.documents_admitted,
            sentences_admitted: admission.sentences_admitted,
            tokens_admitted: admission.tokens_admitted,
        };
        if limit == 0 || admitted_pairs == 0 {
            result.patterns = (0..self.header.patterns.len())
                .map(|pattern| PatternTop {
                    pattern,
                    rows: Vec::new(),
                })
                .collect();
            return Ok(result);
        }
        result.patterns = if admitted_pairs <= document_major_pairs {
            self.top_by_document(mask, limit)?
        } else {
            (0..self.header.patterns.len())
                .map(|pattern| {
                    Ok(PatternTop {
                        pattern,
                        rows: self.top_by_rank(pattern, mask, limit)?,
                    })
                })
                .collect::<Result<_, CountTableError>>()?
        };
        Ok(result)
    }

    /// Joins an entry's ascending document postings with the metadata cursor.
    /// A table counts each matching document once, including multi-hit documents.
    ///
    /// # Errors
    ///
    /// Returns an error on malformed postings, spill failure or cancellation.
    pub fn entry_metadata(
        &self,
        entry: u32,
        metadata: crate::MetadataIndex,
        mut admits: impl FnMut(u64) -> bool,
        cancellation: &CancellationFlag,
    ) -> Result<(Admission, crate::MetadataRows), CountTableError> {
        check_cancellation(cancellation)?;
        let mut groups = metadata.into_document_tally()?;
        let mut postings = self.document_counts(EntryId(entry))?.peekable();
        let (admission, _) = self.admission_with(|index| {
            check_cancellation(cancellation)?;
            let count = postings
                .next_if(|row| row.position.index() == index)
                .map_or(0, |row| row.occurrences);
            let id = self.document_ids[index];
            if !admits(id) {
                return Ok(false);
            }
            groups.observe_document(
                DocumentTotals {
                    document_id: id,
                    sentences: self.document_sentences[index],
                    tokens: self.document_tokens[index],
                },
                count as usize,
            )?;
            Ok(true)
        })?;
        if postings.next().is_some() {
            return Err(corrupt("entry documents out of order or out of range"));
        }
        Ok((admission, groups.finish()?))
    }

    fn admission(&self, mask: &DocumentMask) -> Result<(Admission, u64), CountTableError> {
        if mask.table != self.instance {
            return Err(corrupt("mask was built for a different table"));
        }
        self.admission_with(|index| Ok(mask.admitted[index]))
    }

    fn admission_with(
        &self,
        mut admits: impl FnMut(usize) -> Result<bool, CountTableError>,
    ) -> Result<(Admission, u64), CountTableError> {
        let document_offsets = self.u64s(&self.document_pair_offsets)?;
        let mut admission = Admission {
            documents_admitted: 0,
            sentences_admitted: 0,
            tokens_admitted: 0,
        };
        let mut admitted_pairs = 0u64;
        for document in 0..self.document_ids.len() {
            if admits(document)? {
                admission.documents_admitted += 1;
                admission.sentences_admitted = checked_sum(
                    admission.sentences_admitted,
                    self.document_sentences[document],
                    "document sentences",
                )?;
                admission.tokens_admitted = checked_sum(
                    admission.tokens_admitted,
                    self.document_tokens[document],
                    "document tokens",
                )?;
                admitted_pairs += document_offsets[document + 1]
                    .checked_sub(document_offsets[document])
                    .ok_or_else(|| corrupt("document pair offsets decrease"))?;
            }
        }
        Ok((admission, admitted_pairs))
    }

    /// Runs [`Self::verify`] and retains the verified table for selected-pattern queries.
    ///
    /// # Errors
    ///
    /// Propagates any verification failure.
    pub fn into_verified(self) -> Result<VerifiedCountTable, CountTableError> {
        self.verify()?;
        Ok(VerifiedCountTable(self))
    }

    /// Every pattern's occurrences and works under `mask`, in pattern order,
    /// including patterns with none.
    pub fn pattern_totals(
        &self,
        mask: &DocumentMask,
    ) -> Result<Vec<PatternTotal>, CountTableError> {
        if mask.table != self.instance {
            return Err(corrupt("mask was built for a different table"));
        }
        let offsets = self.u64s(&self.document_pattern_offsets)?;
        let patterns = self.u32s(&self.document_patterns)?;
        let counts = self.u64s(&self.document_pattern_counts)?;
        let mut totals = (0..self.header.patterns.len())
            .map(|pattern| PatternTotal {
                pattern,
                occurrences: 0,
                works: 0,
            })
            .collect::<Vec<_>>();
        for (document, admitted) in mask.admitted.iter().enumerate() {
            if !*admitted {
                continue;
            }
            let range = offsets[document] as usize..offsets[document + 1] as usize;
            let (Some(patterns), Some(counts)) = (patterns.get(range.clone()), counts.get(range))
            else {
                return Err(corrupt("document pattern offsets out of range"));
            };
            for (pattern, count) in patterns.iter().zip(counts) {
                let total = totals
                    .get_mut(*pattern as usize)
                    .ok_or_else(|| corrupt("document pattern out of range"))?;
                total.occurrences =
                    checked_sum(total.occurrences, *count, "document pattern counts")?;
                total.works += 1;
            }
        }
        Ok(totals)
    }

    /// Every entry with a nonzero count under `mask`, pattern by pattern and
    /// within a pattern in [`PatternTop`]'s order. Each pattern's rows are
    /// ordered through sorted runs that hold at most
    /// `policy.max_pending_keys` rows in memory and reserve their files from
    /// `budget`.
    pub fn rows<'a>(
        &'a self,
        mask: &'a DocumentMask,
        policy: SpillPolicy,
        budget: Arc<TempBudget>,
    ) -> Result<TableRows<'a>, CountTableError> {
        let (admission, _) = self.admission(mask)?;
        Ok(TableRows {
            table: self,
            mask,
            policy,
            budget,
            admission,
            next_pattern: 0,
            current: None,
            failed: false,
        })
    }

    /// The occurrences of `pattern` in each document, indexed like
    /// [`Self::document_ids`].
    pub fn pattern_document_counts(&self, pattern: usize) -> Result<Vec<u64>, CountTableError> {
        self.pattern_document_counts_iter(pattern)?.collect()
    }

    /// Streams one pattern's count per document, in [`Self::document_ids`] order.
    pub fn pattern_document_counts_iter(
        &self,
        pattern: usize,
    ) -> Result<impl Iterator<Item = Result<u64, CountTableError>> + '_, CountTableError> {
        if pattern >= self.header.patterns.len() {
            return Err(corrupt("pattern out of range"));
        }
        let offsets = self.u64s(&self.document_pattern_offsets)?;
        let patterns = self.u32s(&self.document_patterns)?;
        let counts = self.u64s(&self.document_pattern_counts)?;
        Ok((0..self.document_ids.len()).map(move |document| {
            let range = offsets[document] as usize..offsets[document + 1] as usize;
            let (Some(patterns), Some(counts)) = (patterns.get(range.clone()), counts.get(range))
            else {
                return Err(corrupt("document pattern offsets out of range"));
            };
            patterns
                .iter()
                .zip(counts)
                .filter(|(found, _)| **found as usize == pattern)
                .try_fold(0u64, |total, (_, count)| {
                    checked_sum(total, *count, "document pattern counts")
                })
        }))
    }

    /// Streams one pattern in count/rank order using the caller's spill policy and temporary budget.
    ///
    /// # Errors
    ///
    /// Besides the table's own errors, [`CountTableError::Cancelled`] once
    /// `cancellation` is raised, from this call or from the next row.
    pub fn ranked_pattern_rows(
        &self,
        pattern: usize,
        mask: &DocumentMask,
        policy: SpillPolicy,
        budget: Arc<TempBudget>,
        cancellation: &CancellationFlag,
    ) -> Result<impl Iterator<Item = Result<TopRow, CountTableError>> + use<>, CountTableError>
    {
        self.admission(mask)?;
        let mut rows = self.pattern_rows(pattern, mask, policy, &budget, cancellation)?;
        let cancellation = cancellation.clone();
        let mut finished = false;
        Ok(std::iter::from_fn(move || {
            if finished {
                return None;
            }
            if let Err(error) = check_cancellation(&cancellation) {
                finished = true;
                return Some(Err(error));
            }
            match rows.next_entry() {
                Ok(Some((row, _))) => Some(Ok(TopRow {
                    entry: row.entry,
                    count: u64::MAX - row.inverted_count,
                    works: row.works,
                })),
                Ok(None) => {
                    finished = true;
                    None
                }
                Err(error) => {
                    finished = true;
                    Some(Err(error.into()))
                }
            }
        }))
    }

    /// Every entry of `pattern` with a nonzero count under `mask`, in entry
    /// order: the rows of [`Self::ranked_pattern_rows`] without ordering
    /// them, holding one block of rows at a time.
    ///
    /// # Errors
    ///
    /// A mask built for another table, a corrupt table, or
    /// [`CountTableError::Cancelled`] once `cancellation` is raised, checked
    /// before every block.
    pub fn unranked_pattern_rows<'a>(
        &'a self,
        pattern: usize,
        mask: &'a DocumentMask,
        cancellation: &CancellationFlag,
    ) -> Result<impl Iterator<Item = Result<TopRow, CountTableError>> + 'a, CountTableError> {
        if mask.table != self.instance {
            return Err(corrupt("mask was built for a different table"));
        }
        let std::ops::Range { mut start, end } = self.pattern_range(pattern)?;
        let cancellation = cancellation.clone();
        let mut block = Vec::new().into_iter();
        Ok(std::iter::from_fn(move || {
            loop {
                if let Some(row) = block.next() {
                    return Some(Ok(row));
                }
                if start >= end {
                    return None;
                }
                if let Err(error) = check_cancellation(&cancellation) {
                    start = end;
                    return Some(Err(error));
                }
                let stop = start.saturating_add(CANCELLATION_INTERVAL).min(end);
                let rows = crate::in_pool(self.pool.as_deref(), || {
                    (start..stop)
                        .into_par_iter()
                        .with_min_len(4096)
                        .map(|entry| self.conditioned(EntryId(entry as u32), mask))
                        .filter(|row| row.as_ref().map_or(true, |row| row.count > 0))
                        .collect::<Result<Vec<_>, _>>()
                });
                start = stop;
                match rows {
                    Ok(rows) => block = rows.into_iter(),
                    Err(error) => {
                        start = end;
                        return Some(Err(error));
                    }
                }
            }
        }))
    }

    /// Every entry of `pattern` with a nonzero count under `mask`, in
    /// [`PatternTop`]'s order, held in memory.
    pub fn pattern_entries(
        &self,
        pattern: usize,
        mask: &DocumentMask,
    ) -> Result<Vec<TopRow>, CountTableError> {
        if mask.table != self.instance {
            return Err(corrupt("mask was built for a different table"));
        }
        let range = self.pattern_range(pattern)?;
        let rows = crate::in_pool(self.pool.as_deref(), || {
            range
                .into_par_iter()
                .with_min_len(4096)
                .map(|entry| self.conditioned(EntryId(entry as u32), mask))
                .filter(|row| row.as_ref().map_or(true, |row| row.count > 0))
                .collect::<Result<Vec<_>, _>>()
        })?;
        Ok(ranked(rows, usize::MAX))
    }

    fn pattern_rows(
        &self,
        pattern: usize,
        mask: &DocumentMask,
        policy: SpillPolicy,
        budget: &Arc<TempBudget>,
        cancellation: &CancellationFlag,
    ) -> Result<SortedDrain<RowOrder>, CountTableError> {
        let std::ops::Range { start, end } = self.pattern_range(pattern)?;
        let mut ordered = SortedRunCounts::with_policy(policy, Arc::clone(budget))?;
        ordered.set_cancellation(cancellation.clone());
        let mut at = start;
        while at < end {
            check_cancellation(cancellation)?;
            let stop = (at + CANCELLATION_INTERVAL).min(end);
            let rows = crate::in_pool(self.pool.as_deref(), || {
                (at..stop)
                    .into_par_iter()
                    .with_min_len(4096)
                    .map(|entry| self.conditioned(EntryId(entry as u32), mask))
                    .filter(|row| row.as_ref().map_or(true, |row| row.count > 0))
                    .collect::<Result<Vec<_>, _>>()
            })?;
            for row in rows {
                ordered.add(
                    RowOrder {
                        inverted_count: u64::MAX - row.count,
                        entry: row.entry,
                        works: row.works,
                    },
                    1,
                )?;
            }
            at = stop;
        }
        ordered
            .into_sorted_drain()
            .map_err(|error| cancelled_or(cancellation, error.into()))
    }

    /// The documents holding `entry`, indexed like [`Self::document_ids`] and
    /// ascending, with its count in each.
    pub fn entry_documents(&self, entry: u32) -> Result<(&[u32], &[u32]), CountTableError> {
        let offsets = self.u64s(&self.entry_pair_offsets)?;
        let start = *offsets
            .get(entry as usize)
            .ok_or_else(|| corrupt("entry out of range"))? as usize;
        let end = *offsets
            .get(entry as usize + 1)
            .ok_or_else(|| corrupt("entry out of range"))? as usize;
        let documents = self
            .u32s(&self.pair_documents)?
            .get(start..end)
            .ok_or_else(|| corrupt("entry pair offsets out of range"))?;
        let counts = self
            .u32s(&self.pair_counts)?
            .get(start..end)
            .ok_or_else(|| corrupt("entry pair offsets out of range"))?;
        Ok((documents, counts))
    }

    /// The corpus sentence ordinals of the sentences `entry` occurs in,
    /// ascending, with its count in each.
    pub fn entry_sentences(&self, entry: u32) -> Result<(&[u32], &[u32]), CountTableError> {
        let offsets = self.u64s(&self.entry_sentence_offsets)?;
        let start = *offsets
            .get(entry as usize)
            .ok_or_else(|| corrupt("entry out of range"))? as usize;
        let end = *offsets
            .get(entry as usize + 1)
            .ok_or_else(|| corrupt("entry out of range"))? as usize;
        let out_of_range = || corrupt("entry sentence offsets out of range");
        let sentences = self
            .u32s(&self.entry_sentences)?
            .get(start..end)
            .ok_or_else(out_of_range)?;
        let counts = self
            .u32s(&self.entry_sentence_counts)?
            .get(start..end)
            .ok_or_else(out_of_range)?;
        Ok((sentences, counts))
    }

    /// Sums over the admitted documents of each slot of `slots`, in slot
    /// order: the documents, sentences and tokens, and `counts` — pairs of
    /// a document index of [`Self::document_ids`] and a count — as `count`,
    /// with the documents of a nonzero count as `works`. A document counts
    /// once under each of its slots. `slots` numbers the table's documents.
    ///
    /// # Errors
    ///
    /// Returns an error if the mask belongs to another table, the number of documents
    /// in `slots` differs from the table's count, a document index is out of range,
    /// or a sum exceeds `u64::MAX`.
    pub fn value_counts(
        &self,
        slots: &impl DocumentSlots,
        mask: &DocumentMask,
        counts: impl IntoIterator<Item = (usize, u64)>,
    ) -> Result<Vec<ValueCount>, CountTableError> {
        self.value_counts_cancellable(slots, mask, counts, &CancellationFlag::new())
    }

    /// As [`Self::value_counts`], with cancellation checked during document aggregation.
    ///
    /// # Errors
    ///
    /// As [`Self::value_counts`], or [`CountTableError::Cancelled`] if cancellation is raised.
    pub fn value_counts_cancellable(
        &self,
        slots: &impl DocumentSlots,
        mask: &DocumentMask,
        counts: impl IntoIterator<Item = (usize, u64)>,
        cancellation: &CancellationFlag,
    ) -> Result<Vec<ValueCount>, CountTableError> {
        check_cancellation(cancellation)?;
        if mask.table != self.instance || slots.document_count() != self.document_ids.len() {
            return Err(corrupt("mask or slots were built for a different table"));
        }
        let mut sums = vec![
            ValueCount {
                admission: Admission {
                    documents_admitted: 0,
                    sentences_admitted: 0,
                    tokens_admitted: 0,
                },
                count: 0,
                works: 0,
            };
            slots.slot_count()
        ];
        for document in 0..slots.document_count() {
            check_cancellation(cancellation)?;
            if !mask.admitted[document] {
                continue;
            }
            for slot in slots.slots(document) {
                let admission = &mut sums[*slot as usize].admission;
                admission.documents_admitted += 1;
                admission.sentences_admitted = checked_sum(
                    admission.sentences_admitted,
                    self.document_sentences[document],
                    "document sentences",
                )?;
                admission.tokens_admitted = checked_sum(
                    admission.tokens_admitted,
                    self.document_tokens[document],
                    "document tokens",
                )?;
            }
        }
        for (document, count) in counts {
            check_cancellation(cancellation)?;
            let admitted = *mask
                .admitted
                .get(document)
                .ok_or_else(|| corrupt("document out of range"))?;
            if !admitted {
                continue;
            }
            for slot in slots.slots(document) {
                let sum = &mut sums[*slot as usize];
                sum.count = checked_sum(sum.count, count, "document counts")?;
                sum.works += u64::from(count > 0);
            }
        }
        check_cancellation(cancellation)?;
        Ok(sums)
    }

    fn conditioned(&self, entry: EntryId, mask: &DocumentMask) -> Result<TopRow, CountTableError> {
        let mut row = TopRow {
            entry: entry.0,
            count: 0,
            works: 0,
        };
        for posting in self.document_counts(entry)? {
            if mask.admits(posting.position.index()) {
                row.count += u64::from(posting.occurrences);
                row.works += 1;
            }
        }
        Ok(row)
    }

    pub fn pattern_range(&self, pattern: usize) -> Result<std::ops::Range<usize>, CountTableError> {
        let [start, end] = self
            .header
            .patterns
            .get(pattern)
            .ok_or_else(|| corrupt("pattern out of range"))?
            .entries;
        Ok(start as usize..end as usize)
    }

    fn top_by_rank(
        &self,
        pattern: usize,
        mask: &DocumentMask,
        limit: usize,
    ) -> Result<Vec<TopRow>, CountTableError> {
        let std::ops::Range { start, end } = self.pattern_range(pattern)?;
        let order = self
            .u32s(&self.ranked_entries)?
            .get(start..end)
            .ok_or_else(|| corrupt("ranked entries out of range"))?;
        let totals = self
            .u64s(&self.ranked_totals)?
            .get(start..end)
            .ok_or_else(|| corrupt("ranked totals out of range"))?;
        let limit = limit.min(order.len());
        let mut best: Vec<TopRow> = Vec::with_capacity(limit.saturating_mul(2).min(order.len()));
        let mut at = 0usize;
        let mut block = 64usize;
        while at < order.len() {
            let floor = if best.len() >= limit {
                best[limit - 1].count
            } else {
                0
            };
            if floor > 0 && totals[at] < floor {
                break;
            }
            let stop = (at + block).min(order.len());
            let found = crate::in_pool(self.pool.as_deref(), || {
                order[at..stop]
                    .par_iter()
                    .with_min_len(1024)
                    .map(|entry| self.conditioned(EntryId(*entry), mask))
                    .filter(|row| {
                        row.as_ref()
                            .map_or(true, |row| row.count > 0 && row.count >= floor)
                    })
                    .collect::<Result<Vec<_>, _>>()
            })?;
            best.extend(found);
            best = ranked(best, limit);
            at = stop;
            block = (block * 2).min(1 << 20);
        }
        Ok(best)
    }

    fn top_by_document(
        &self,
        mask: &DocumentMask,
        limit: usize,
    ) -> Result<Vec<PatternTop>, CountTableError> {
        let offsets = self.u64s(&self.document_pair_offsets)?;
        let entries = self.u32s(&self.document_entries)?;
        let counts = self.u32s(&self.document_counts)?;
        let mut sums: rustc_hash::FxHashMap<u32, (u64, u64)> = rustc_hash::FxHashMap::default();
        for (document, admitted) in mask.admitted.iter().enumerate() {
            if !*admitted {
                continue;
            }
            let range = offsets[document] as usize..offsets[document + 1] as usize;
            let (Some(entries), Some(counts)) = (entries.get(range.clone()), counts.get(range))
            else {
                return Err(corrupt("document pair offsets out of range"));
            };
            for (entry, count) in entries.iter().zip(counts) {
                let sum = sums.entry(*entry).or_insert((0, 0));
                sum.0 += u64::from(*count);
                sum.1 += 1;
            }
        }
        let mut per_pattern: Vec<Vec<TopRow>> = vec![Vec::new(); self.header.patterns.len()];
        for (entry, (count, works)) in sums {
            let pattern = self
                .header
                .patterns
                .partition_point(|pattern| pattern.entries[1] <= u64::from(entry));
            per_pattern
                .get_mut(pattern)
                .ok_or_else(|| corrupt("document entry out of range"))?
                .push(TopRow {
                    entry,
                    count,
                    works,
                });
        }
        Ok(per_pattern
            .into_iter()
            .enumerate()
            .map(|(pattern, rows)| PatternTop {
                pattern,
                rows: ranked(rows, limit),
            })
            .collect())
    }

    /// Checks every offset, document index, count and key against the
    /// header; reads the whole table.
    pub fn verify(&self) -> Result<(), CountTableError> {
        let monotonic = |offsets: &[u64], last: u64, name: &str| {
            if offsets.first() != Some(&0)
                || offsets.last() != Some(&last)
                || offsets.windows(2).any(|pair| pair[0] > pair[1])
            {
                Err(corrupt(format!(
                    "{name} are not ascending from 0 to {last}"
                )))
            } else {
                Ok(())
            }
        };
        monotonic(
            self.u64s(&self.value_offsets)?,
            self.header.value_bytes,
            "value offsets",
        )?;
        monotonic(
            self.u64s(&self.entry_key_offsets)?,
            self.header.key_words,
            "entry key offsets",
        )?;
        monotonic(
            self.u64s(&self.entry_pair_offsets)?,
            self.header.pairs,
            "entry pair offsets",
        )?;
        monotonic(
            self.u64s(&self.document_pair_offsets)?,
            self.header.pairs,
            "document pair offsets",
        )?;
        monotonic(
            self.u64s(&self.entry_sentence_offsets)?,
            self.header.sentences,
            "entry sentence offsets",
        )?;
        let mut previous = None;
        for rank in 0..self.header.values as u32 {
            let value = self.value(rank)?;
            if previous.is_some_and(|previous| previous >= value) {
                return Err(corrupt("values are not strictly ascending"));
            }
            previous = Some(value);
        }
        for pattern in 0..self.header.patterns.len() {
            let range = self.pattern_range(pattern)?;
            let mut last = None;
            for entry in range {
                let (schema, words) = self.entry_key(EntryId(entry as u32))?;
                let order = entry_order(&self.header.schemas, schema, words)
                    .ok_or_else(|| corrupt("entry key does not match its schema"))?;
                if last.as_ref().is_some_and(|last| *last >= order) {
                    return Err(corrupt(format!(
                        "entries of pattern {pattern} are not in key order"
                    )));
                }
                last = Some(order);
            }
        }
        if self.document_ids.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(corrupt("document IDs are not ascending"));
        }
        for (values, name) in [
            (&self.document_sentences[..], "document sentences"),
            (&self.document_tokens[..], "document tokens"),
            (
                self.u64s(&self.document_pattern_counts)?,
                "document pattern counts",
            ),
        ] {
            values
                .iter()
                .try_fold(0u64, |total, value| checked_sum(total, *value, name))?;
        }
        let entry_offsets = self.u64s(&self.entry_pair_offsets)?;
        let documents = self.u32s(&self.pair_documents)?;
        let counts = self.u32s(&self.pair_counts)?;
        for (entry, range) in entry_offsets.windows(2).enumerate() {
            self.group(entry as u32)?;
            let range = range[0] as usize..range[1] as usize;
            if range.is_empty() {
                return Err(corrupt(format!("entry {entry} has no pair")));
            }
            let documents = &documents[range.clone()];
            if documents.windows(2).any(|pair| pair[0] >= pair[1])
                || documents
                    .last()
                    .is_some_and(|last| u64::from(*last) >= self.header.documents)
            {
                return Err(corrupt(format!("entry {entry} has invalid documents")));
            }
            if counts[range.clone()].contains(&0) {
                return Err(corrupt(format!("entry {entry} has a zero count")));
            }
            let total = counts[range.clone()]
                .iter()
                .map(|count| u64::from(*count))
                .sum::<u64>();
            let (sentences, sentence_counts) = self.entry_sentences(entry as u32)?;
            if sentences.windows(2).any(|pair| pair[0] >= pair[1])
                || sentences.len() < range.len()
                || sentence_counts.contains(&0)
                || sentence_counts
                    .iter()
                    .map(|count| u64::from(*count))
                    .sum::<u64>()
                    != total
            {
                return Err(corrupt(format!("entry {entry} has invalid sentences")));
            }
        }
        let order = self.u32s(&self.ranked_entries)?;
        let ranked_totals = self.u64s(&self.ranked_totals)?;
        for pattern in 0..self.header.patterns.len() {
            let std::ops::Range { start, end } = self.pattern_range(pattern)?;
            let mut previous = None;
            for position in start..end {
                let entry = order[position] as usize;
                if !(start..end).contains(&entry) {
                    return Err(corrupt("ranked entry is outside its pattern"));
                }
                let range = entry_offsets[entry] as usize..entry_offsets[entry + 1] as usize;
                let total = counts[range]
                    .iter()
                    .map(|count| u64::from(*count))
                    .sum::<u64>();
                let rank = (total, std::cmp::Reverse(entry));
                if ranked_totals[position] != total
                    || previous.is_some_and(|previous| previous <= rank)
                {
                    return Err(corrupt("ranked entries are out of order or repeated"));
                }
                previous = Some(rank);
            }
        }
        let document_offsets = self.u64s(&self.document_pair_offsets)?;
        let document_entries = self.u32s(&self.document_entries)?;
        let document_counts = self.u32s(&self.document_counts)?;
        for document in 0..self.document_ids.len() {
            let range =
                document_offsets[document] as usize..document_offsets[document + 1] as usize;
            let entries = &document_entries[range.clone()];
            if entries.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(corrupt("document entries are not strictly ascending"));
            }
            for (entry, count) in entries.iter().zip(&document_counts[range]) {
                let (entry_documents, entry_counts) = self.entry_documents(*entry)?;
                let pair = entry_documents
                    .binary_search(&(document as u32))
                    .map_err(|_| corrupt("document-major pairs differ from entry-major pairs"))?;
                if entry_counts[pair] != *count {
                    return Err(corrupt(
                        "document-major pairs differ from entry-major pairs",
                    ));
                }
            }
        }
        monotonic(
            self.u64s(&self.document_pattern_offsets)?,
            self.header.document_patterns,
            "document pattern offsets",
        )?;
        let pattern_offsets = self.u64s(&self.document_pattern_offsets)?;
        let patterns = self.u32s(&self.document_patterns)?;
        let pattern_counts = self.u64s(&self.document_pattern_counts)?;
        for document in 0..self.document_ids.len() {
            let mut expected: Vec<(u32, u64)> = Vec::new();
            for pair in document_offsets[document] as usize..document_offsets[document + 1] as usize
            {
                let pattern = self.header.patterns.partition_point(|pattern| {
                    pattern.entries[1] <= u64::from(document_entries[pair])
                }) as u32;
                match expected.last_mut() {
                    Some((last, total)) if *last == pattern => {
                        *total += u64::from(document_counts[pair]);
                    }
                    _ => expected.push((pattern, u64::from(document_counts[pair]))),
                }
            }
            let range = pattern_offsets[document] as usize..pattern_offsets[document + 1] as usize;
            if patterns[range.clone()]
                .iter()
                .copied()
                .zip(pattern_counts[range].iter().copied())
                .ne(expected)
            {
                return Err(corrupt(format!(
                    "document {document}'s pattern totals differ from its pairs"
                )));
            }
        }
        Ok(())
    }
}

fn read_header(path: &Path) -> Result<Header, CountTableError> {
    Ok(sidecar::read_header(
        path,
        COUNT_TABLE_FORMAT,
        COUNT_TABLE_VERSION,
    )?)
}

fn ranked(mut rows: Vec<TopRow>, limit: usize) -> Vec<TopRow> {
    let order = |left: &TopRow, right: &TopRow| {
        right
            .count
            .cmp(&left.count)
            .then(left.entry.cmp(&right.entry))
    };
    if rows.len() > limit {
        rows.select_nth_unstable_by(limit - 1, order);
        rows.truncate(limit);
    }
    rows.sort_unstable_by(order);
    rows
}

#[cfg(test)]
mod transpose_tests {
    use super::*;

    #[test]
    fn selected_total_stops_during_the_document_scan() {
        let cancellation = CancellationFlag::new();
        let mut visited = 0;
        let rows = (0..10_000).map(|document| {
            visited += 1;
            if document == 10 {
                cancellation.cancel();
            }
            Some(3)
        });
        assert!(matches!(
            selected_total(0, rows, &cancellation),
            Err(CountTableError::Cancelled)
        ));
        assert!(visited < 10_000);
    }

    #[test]
    fn a_table_with_only_an_empty_value_can_be_read() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("empty");
        let key = CountTableKey {
            analysis_identity: AnalysisIdentity::from_bytes([0x0a; 32]),
            catalog_fingerprint: "catalog".into(),
            matcher_revision: "matcher".into(),
        };
        let mut writer = CountTableWriter::create(
            &path,
            key.clone(),
            vec!["word".into()],
            vec![GroupSchema {
                kind: GroupKind::Surface,
                names: Vec::new(),
            }],
            &[""],
            &[DocumentTotals {
                document_id: 1,
                sentences: 1,
                tokens: 1,
            }],
        )
        .unwrap();
        writer.begin_entry(0, 0, &[0]).unwrap();
        writer.add_sentence(0, 0, 1).unwrap();
        writer
            .finish(&CancellationFlag::new())
            .unwrap()
            .publish()
            .unwrap();
        let table = CountTable::open(&path, &key).unwrap();
        assert_eq!(table.group(0).unwrap(), Group::Surface(""));
    }

    #[test]
    fn document_major_counts_preserve_a_document_larger_than_one_window() {
        check_transpose(1, u64::MAX, 168);
        check_transpose(1, 0, 0);
        check_transpose(8, u64::MAX, 0);
    }

    #[test]
    fn staged_vocabulary_ranks_values_and_rejects_unsorted_input() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("table");
        let long = "猫".repeat(1 << 18);
        let values = ["", "a", "a\0", "あ", &long];
        {
            let vocabulary =
                CountTableVocabulary::stage(&path, values.into_iter().map(Ok)).unwrap();
            for (rank, value) in values.iter().enumerate() {
                assert_eq!(vocabulary.rank(value).unwrap(), rank as u32);
                for hint in [0, 1, 2, 3, 4, u32::MAX] {
                    assert_eq!(vocabulary.rank_near(value, hint).unwrap(), rank as u32);
                    assert!(vocabulary.rank_near("missing", hint).is_err());
                }
            }
            assert!(vocabulary.rank("missing").is_err());
        }
        for bad in [["a", "a"], ["b", "a"]] {
            assert!(CountTableVocabulary::stage(&path, bad.into_iter().map(Ok)).is_err());
        }
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    fn check_transpose(window_pairs: usize, limit: u64, expected_peak: u64) {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("table");
        let key = CountTableKey {
            analysis_identity: AnalysisIdentity::from_bytes([0x0a; 32]),
            catalog_fingerprint: "catalog".into(),
            matcher_revision: "matcher".into(),
        };
        let documents = [101, 202, 303, 404].map(|document_id| DocumentTotals {
            document_id,
            sentences: 100,
            tokens: 100,
        });
        let values = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        let budget = Arc::new(TempBudget::new(limit));
        let mut writer = CountTableWriter::create(
            &path,
            key.clone(),
            vec!["first".into(), "second".into()],
            vec![GroupSchema {
                kind: GroupKind::Surface,
                names: Vec::new(),
            }],
            &values,
            &documents,
        )
        .expect("writer")
        .with_temp_budget(Arc::clone(&budget));
        for (index, document) in documents.iter().enumerate() {
            assert_eq!(
                writer.document_index(document.document_id).unwrap(),
                index as u32
            );
        }
        for missing in [0, 102, 405, u64::MAX] {
            assert!(writer.document_index(missing).is_err());
        }
        for entry in 0..10u32 {
            writer
                .begin_entry(usize::from(entry >= 6), 0, &[entry])
                .expect("entry");
            writer
                .add_sentence(0, u64::from(entry), u64::from(entry + 1))
                .expect("first document");
            if entry.is_multiple_of(2) {
                writer
                    .add_sentence(1, u64::from(entry + 100), u64::from(entry + 2))
                    .expect("second document");
            }
            if entry == 1 || entry == 9 {
                writer
                    .add_sentence(2, u64::from(entry + 1000), u64::from(entry + 3))
                    .expect("third document");
            }
        }
        writer
            .finish_with_window_pairs(&CancellationFlag::new(), window_pairs)
            .expect("finish")
            .publish()
            .expect("publish");
        assert_eq!(budget.used_bytes(), 0);
        assert_eq!(budget.peak_used_bytes(), expected_peak);
        let table = CountTable::open(&path, &key).expect("open");
        assert_eq!(table.document_ids(), &[101, 202, 303, 404]);
        for (component, values) in [
            (
                DOCUMENT_ENTRIES,
                vec![0u32, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 2, 4, 6, 8, 1, 9],
            ),
            (
                DOCUMENT_COUNTS,
                vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 2, 4, 6, 8, 10, 4, 12],
            ),
            (DOCUMENT_PATTERNS, vec![0, 1, 0, 1, 0, 1]),
        ] {
            let expected = values
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            assert_eq!(
                fs::read(path.join(component)).expect("component"),
                expected,
                "{component}"
            );
        }
        for (component, values) in [
            (DOCUMENT_PAIR_OFFSETS, vec![0u64, 10, 15, 17, 17]),
            (DOCUMENT_PATTERN_COUNTS, vec![21, 34, 12, 18, 4, 12]),
            (DOCUMENT_PATTERN_OFFSETS, vec![0, 2, 4, 6, 6]),
        ] {
            let expected = values
                .into_iter()
                .flat_map(u64::to_le_bytes)
                .collect::<Vec<_>>();
            assert_eq!(
                fs::read(path.join(component)).expect("component"),
                expected,
                "{component}"
            );
        }
    }
}
