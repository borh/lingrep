//! Exact bounded aggregation for `(authored pattern, document, typed group)` keys,
//! and for per-pattern counts under each section label or document metadata value.

mod identity;
use identity::{NamedField, shard_hash};
use lingrep_corpus::CountTableVocabulary;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;

use compact_str::CompactString;
use crossbeam_channel::{Receiver, Sender};
use indexmap::{IndexMap, IndexSet};
use lingrep_core::execution::{CancellationFlag, ExecutionError, SentenceLocation, surface_group};
use lingrep_core::fsm::{
    CatalogPolicy, GroupBy, LexicalProjectedKeyField, LexicalProjectedKeyValue, ProjectedKeyField,
    PublishedRecord, RecordView,
};
use lingrep_core::spill::{SortedDrain, SortedRunCounts, SpillPolicy, TempBudget};
use lingrep_core::test_scale::ScaleKnob;
use lingrep_core::token_match::TokenSequence;
use rustc_hash::FxBuildHasher;
use serde::{Deserialize, Serialize};

use crate::protocol::query::{
    MetadataValueData, PatternCount, PatternGroupingCoverage, SectionData,
};

/// Keys held in the scan buffer before it spills a run.
const DEFAULT_RESIDENT_KEYS: usize = 65_536;
const DEFAULT_MERGE_FAN_IN: usize = 16;
const MIN_MERGE_FAN_IN: usize = 2;

pub(crate) fn resident_keys() -> usize {
    ScaleKnob::SummaryResidentKeys.or(DEFAULT_RESIDENT_KEYS)
}

/// Keys carried per message from the scan to a counting shard.
///
/// Big enough that channel synchronization is amortized to noise, small
/// enough that a batch is a bounded allocation and backpressure engages
/// within a fraction of a second of a shard falling behind.
const AGGREGATION_BATCH_KEYS: usize = 4096;

/// Batches a shard's queue holds before the scan blocks on it.
const SHARD_QUEUE_BATCHES: usize = 16;

/// Dense index in a shard vocabulary or its canonical sorted union.
type ValueId = u32;

#[derive(Default)]
struct ValueInterner {
    payload_bytes: usize,
    values: IndexSet<Box<str>, BuildHasherDefault<rustc_hash::FxHasher>>,
}

impl ValueInterner {
    // Budget two values per group for pairs such as lemma and spelling.
    // A separate UTF-8 budget limits long surfaces to 4 MiB at the default
    // size. Finish the current group before freezing either way.
    fn full(&self, resident_keys: usize) -> bool {
        self.values.len() >= resident_keys.saturating_mul(2)
            || self.payload_bytes >= resident_keys.saturating_mul(64)
    }

    /// Borrows, so a repeat sighting — overwhelmingly the common case — costs
    /// a hash and a probe and nothing else, and only a first sighting
    /// allocates. This is why [`AggregationInput`] hands over the record's own
    /// fields rather than a clone of them.
    fn intern(&mut self, value: &str) -> io::Result<ValueId> {
        let index = if let Some(index) = self.values.get_index_of(value) {
            #[cfg(feature = "bench-instrumentation")]
            lingrep_core::pipeline_work::add(
                lingrep_core::pipeline_work::Counter::SummaryValuesReused,
                1,
            );

            index
        } else {
            #[cfg(feature = "bench-instrumentation")]
            lingrep_core::pipeline_work::add(
                lingrep_core::pipeline_work::Counter::SummaryValuesInterned,
                1,
            );
            self.payload_bytes = self.payload_bytes.saturating_add(value.len());
            self.values.insert_full(Box::from(value)).0
        };
        ValueId::try_from(index).map_err(|_| value_count_overflow())
    }
}

fn value_count_overflow() -> io::Error {
    io::Error::other("summary interned value count exceeds u32")
}

fn remap_value(value: ValueId, ranks: &[ValueId]) -> io::Result<ValueId> {
    ranks
        .get(value as usize)
        .copied()
        .ok_or_else(|| io::Error::other("summary key value is absent from the canonical table"))
}

fn resolve_value(value: ValueId, values: &[Box<str>]) -> io::Result<String> {
    values
        .get(value as usize)
        .map(|value| value.as_ref().to_owned())
        .ok_or_else(|| io::Error::other("summary key value is out of range"))
}

/// Granularity at which a [`SummaryPartition`] groups occurrences.
///
/// Sentences always belong to a document, so a sentence ordinal cannot exist
/// without its document ordinal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SummaryScope {
    Corpus,
    Document(u64),
    Sentence {
        document_ordinal: u64,
        sentence_ordinal: u64,
    },
    CorpusTokenWidth(u64),
    DocumentTokenWidth {
        document_ordinal: u64,
        token_width: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SummaryPartition {
    pub pattern_ordinal: u64,
    pub scope: SummaryScope,
}

impl PartialOrd for SummaryPartition {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SummaryPartition {
    fn cmp(&self, other: &Self) -> Ordering {
        (
            self.pattern_ordinal,
            self.document_ordinal(),
            self.sentence_ordinal(),
            self.token_width(),
        )
            .cmp(&(
                other.pattern_ordinal,
                other.document_ordinal(),
                other.sentence_ordinal(),
                other.token_width(),
            ))
    }
}

impl SummaryPartition {
    /// The partition of a summary that is not split by document.
    #[must_use]
    pub const fn pattern(pattern_ordinal: u64) -> Self {
        Self {
            pattern_ordinal,
            scope: SummaryScope::Corpus,
        }
    }

    /// The partition of a per-document summary.
    #[must_use]
    pub const fn document(pattern_ordinal: u64, document_ordinal: u64) -> Self {
        Self {
            pattern_ordinal,
            scope: SummaryScope::Document(document_ordinal),
        }
    }

    /// The partition of a per-sentence count-table summary.
    #[must_use]
    pub const fn sentence(
        pattern_ordinal: u64,
        document_ordinal: u64,
        sentence_ordinal: u64,
    ) -> Self {
        Self {
            pattern_ordinal,
            scope: SummaryScope::Sentence {
                document_ordinal,
                sentence_ordinal,
            },
        }
    }

    #[must_use]
    pub const fn document_ordinal(&self) -> Option<u64> {
        match self.scope {
            SummaryScope::Corpus | SummaryScope::CorpusTokenWidth(_) => None,
            SummaryScope::Document(document_ordinal)
            | SummaryScope::DocumentTokenWidth {
                document_ordinal, ..
            }
            | SummaryScope::Sentence {
                document_ordinal, ..
            } => Some(document_ordinal),
        }
    }

    #[must_use]
    pub const fn sentence_ordinal(&self) -> Option<u64> {
        match self.scope {
            SummaryScope::Corpus
            | SummaryScope::Document(_)
            | SummaryScope::CorpusTokenWidth(_)
            | SummaryScope::DocumentTokenWidth { .. } => None,
            SummaryScope::Sentence {
                sentence_ordinal, ..
            } => Some(sentence_ordinal),
        }
    }

    pub(crate) const fn token_width(self) -> Option<u64> {
        match self.scope {
            SummaryScope::CorpusTokenWidth(width)
            | SummaryScope::DocumentTokenWidth {
                token_width: width, ..
            } => Some(width),
            _ => None,
        }
    }

    pub(crate) fn with_token_width(self, token_width: u64) -> Option<Self> {
        let scope = match self.scope {
            SummaryScope::Corpus => SummaryScope::CorpusTokenWidth(token_width),
            SummaryScope::Document(document_ordinal) => SummaryScope::DocumentTokenWidth {
                document_ordinal,
                token_width,
            },
            _ => return None,
        };
        Some(Self { scope, ..self })
    }

    pub(crate) const fn without_token_width(self) -> Self {
        match self.scope {
            SummaryScope::CorpusTokenWidth(_) => Self::pattern(self.pattern_ordinal),
            SummaryScope::DocumentTokenWidth {
                document_ordinal, ..
            } => Self::document(self.pattern_ordinal, document_ordinal),
            _ => self,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryRow {
    pub partition: SummaryPartition,
    pub rank: u64,
    pub group: AggregationGroup,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct SummaryKey {
    partition: SummaryPartition,
    group: StoredGroup,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub(crate) struct SummaryOrder<G> {
    pub(crate) partition: SummaryPartition,
    pub(crate) count: usize,
    pub(crate) group: G,
}

/// A shard freezes its vocabulary at the resident limit and stores new
/// values in the spill records. Count tables require IDs for all values.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum StoredGroup {
    Text(OwnedAggregationInput),
    Surface(ValueId),
    Unit(ValueId),
    Term(ValueId),
    Key {
        schema: u32,
        values: Vec<ValueId>,
    },
    LexicalKey {
        schema: u32,
        values: Vec<StoredLexicalValue>,
    },
}

/// [`LexicalProjectedKeyValue`] with its strings interned.
///
/// Scalar values sort before segment lists in both representations.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum StoredLexicalValue {
    Scalar(ValueId),
    Segments(Vec<ValueId>),
}

impl StoredGroup {
    /// Rewrites both identities into their canonical form for the ordering
    /// phase: the schema into its deduplicated index, and every value into its
    /// lexicographic rank.
    ///
    /// The rank rewrite is what makes the ordering phase's integer comparison
    /// mean string comparison, so it must happen to every value on the way in —
    /// a group left in scan ids would sort against ranked ones as if its
    /// strings were different.
    fn canonicalize(self, schemas: &[u32], ranks: &[ValueId]) -> io::Result<Self> {
        let schema_of = |schema: &u32| -> io::Result<u32> {
            schemas.get(*schema as usize).copied().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "summary key schema is absent from the canonical remap",
                )
            })
        };
        match &self {
            Self::Text(_) => Ok(self),
            Self::Surface(value) => Ok(Self::Surface(remap_value(*value, ranks)?)),
            Self::Unit(value) => Ok(Self::Unit(remap_value(*value, ranks)?)),
            Self::Term(value) => Ok(Self::Term(remap_value(*value, ranks)?)),
            Self::Key { schema, values } => Ok(Self::Key {
                schema: schema_of(schema)?,
                values: values
                    .iter()
                    .map(|value| remap_value(*value, ranks))
                    .collect::<io::Result<Vec<_>>>()?,
            }),
            Self::LexicalKey { schema, values } => Ok(Self::LexicalKey {
                schema: schema_of(schema)?,
                values: values
                    .iter()
                    .map(|value| match value {
                        StoredLexicalValue::Scalar(value) => {
                            Ok(StoredLexicalValue::Scalar(remap_value(*value, ranks)?))
                        }
                        StoredLexicalValue::Segments(values) => Ok(StoredLexicalValue::Segments(
                            values
                                .iter()
                                .map(|value| remap_value(*value, ranks))
                                .collect::<io::Result<Vec<_>>>()?,
                        )),
                    })
                    .collect::<io::Result<Vec<_>>>()?,
            }),
        }
    }
}

/// A group on its way *in* to the aggregator.
///
/// This is not [`AggregationGroup`], which is a published row's group on the
/// way out. The distinction is ownership: a match record already owns its
/// projected key, and the aggregator only ever reads a value before interning
/// it, so handing over the record's own slice costs nothing while cloning it
/// into an owned group allocated a `String` per projected value per record and
/// freed it again immediately.
///
/// `Surface` is owned because it is the one group with no counterpart in the
/// record — it is rendered from the sentence span, so somebody has to hold it.
#[derive(Clone, Debug)]
pub enum AggregationInput<'a> {
    Surface(String),
    Unit(&'a str),
    Term(&'a str),
    Key(&'a [ProjectedKeyField]),
    LexicalKey(&'a [LexicalProjectedKeyField]),
}

/// An inbound group whose record crossed a partition-work boundary.
///
/// This is the aggregation key in its string form: the inline tally is a map
/// over it and the shard channel carries it to the spill writer.
/// Its equality must therefore mean exactly what
/// [`StoredGroup`]'s does after interning, including the cross-variant rule
/// that an ordinary key equals an all-scalar lexical key with the same field
/// names and values; a divergence would split one group's count across two
/// map entries or two shards.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum OwnedAggregationInput {
    Surface(String),
    Unit(String),
    Term(CompactString),
    Key(Vec<ProjectedKeyField>),
    LexicalKey(Vec<LexicalProjectedKeyField>),
}

impl<'a> AggregationInput<'a> {
    pub(crate) fn from_record(
        policy: &CatalogPolicy,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        record: &RecordView<'a>,
    ) -> Result<Option<Self>, ExecutionError> {
        Ok(match record.group_by(policy) {
            None => None,
            Some(GroupBy::Key) => record.key.map(Self::Key),
            Some(GroupBy::LexicalKey) => record.lexical_key.map(Self::LexicalKey),
            Some(GroupBy::Unit) => record.unit.map(Self::Unit),
            Some(GroupBy::Term) => record
                .lexical
                .map(|lexical| Self::Term(lexical.term.as_str())),
            Some(GroupBy::Surface) => Some(Self::Surface(surface_group(
                sentence,
                record.start..record.end,
                location,
            )?)),
        })
    }

    pub(crate) fn into_group(self) -> AggregationGroup {
        match self {
            Self::Surface(value) => AggregationGroup::Surface(value),
            Self::Unit(value) => AggregationGroup::Unit(value.to_owned()),
            Self::Term(value) => AggregationGroup::Term(value.to_owned()),
            Self::Key(fields) => AggregationGroup::Key(fields.to_vec()),
            Self::LexicalKey(fields) => AggregationGroup::LexicalKey(fields.to_vec()),
        }
    }

    pub(crate) fn into_owned(self) -> OwnedAggregationInput {
        match self {
            Self::Surface(value) => OwnedAggregationInput::Surface(value),
            Self::Unit(value) => OwnedAggregationInput::Unit(value.to_owned()),
            Self::Term(value) => OwnedAggregationInput::Term(CompactString::from(value)),
            Self::Key(fields) => OwnedAggregationInput::Key(fields.to_vec()),
            Self::LexicalKey(fields) => OwnedAggregationInput::LexicalKey(fields.to_vec()),
        }
    }
}

impl OwnedAggregationInput {
    fn into_group(self) -> AggregationGroup {
        match self {
            Self::Surface(v) => AggregationGroup::Surface(v),
            Self::Unit(v) => AggregationGroup::Unit(v),
            Self::Term(v) => AggregationGroup::Term(v.into_string()),
            Self::Key(fields) => AggregationGroup::Key(fields),
            Self::LexicalKey(fields) => AggregationGroup::LexicalKey(fields),
        }
    }

    pub(crate) fn from_published(
        policy: &CatalogPolicy,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        record: PublishedRecord,
    ) -> Result<Option<Self>, ExecutionError> {
        let group_by = RecordView::published(&record).group_by(policy);
        Ok(match group_by {
            None => None,
            Some(GroupBy::Key) => record.key.map(Self::Key),
            Some(GroupBy::LexicalKey) => record.lexical_key.map(Self::LexicalKey),
            Some(GroupBy::Unit) => record.unit.map(Self::Unit),
            Some(GroupBy::Term) => record.raw.lexical.map(|lexical| Self::Term(lexical.term)),
            Some(GroupBy::Surface) => Some(Self::Surface(surface_group(
                sentence,
                record.start..record.end,
                location,
            )?)),
        })
    }

    /// Borrows this group back as the reference-shaped input a shard's
    /// [`GroupStore`] interns from.
    fn as_input(&self) -> AggregationInput<'_> {
        match self {
            Self::Surface(value) => AggregationInput::Surface(value.clone()),
            Self::Unit(value) => AggregationInput::Unit(value),
            Self::Term(value) => AggregationInput::Term(value.as_str()),
            Self::Key(fields) => AggregationInput::Key(fields),
            Self::LexicalKey(fields) => AggregationInput::LexicalKey(fields),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AggregationGroup {
    Surface(String),
    Unit(String),
    Term(String),
    Key(Vec<ProjectedKeyField>),
    LexicalKey(Vec<LexicalProjectedKeyField>),
}

impl AggregationGroup {
    pub(crate) fn as_input(&self) -> AggregationInput<'_> {
        match self {
            Self::Surface(value) => AggregationInput::Surface(value.clone()),
            Self::Unit(value) => AggregationInput::Unit(value),
            Self::Term(value) => AggregationInput::Term(value),
            Self::Key(fields) => AggregationInput::Key(fields),
            Self::LexicalKey(fields) => AggregationInput::LexicalKey(fields),
        }
    }
}

impl<G: Ord> PartialOrd for SummaryOrder<G> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<G: Ord> Ord for SummaryOrder<G> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.partition
            .cmp(&other.partition)
            .then_with(|| other.count.cmp(&self.count))
            .then_with(|| self.group.cmp(&other.group))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct GroupOrder {
    pattern_ordinal: u64,
    group: StoredGroup,
    document_ordinal: u64,
    sentence_ordinal: u64,
}

type CountBatch = Vec<(SummaryPartition, OwnedAggregationInput, usize)>;
type ShardCounts = SortedRunCounts<SummaryKey>;

/// One shard's identity domain, returned with its exact counts.
///
/// `values[id]` is the string local `ValueId` `id` interned; `key_schemas[id]`
/// likewise for local schema ids. Local ids are schedule-dependent and never
/// observable: finalize rewrites both into canonical global identities before
/// anything is ordered or published.
struct ShardSnapshot {
    overflow: Option<Box<SortedRunCounts<Box<str>>>>,
    has_text: bool,
    values: Vec<Box<str>>,
    key_schemas: Vec<Vec<CompactString>>,
}

#[derive(Clone, Copy)]
enum RankSource<'a> {
    Resident(&'a [Box<str>]),
    Staged(&'a TableRanks),
}

enum OrderKeys<'a> {
    Ranks {
        schemas: Vec<u32>,
        values: Vec<ValueId>,
        external: Option<TableLookup<'a>>,
    },
    Text(ShardSnapshot),
}

impl OrderKeys<'_> {
    fn canonicalize(&mut self, group: StoredGroup) -> io::Result<StoredGroup> {
        match self {
            Self::Ranks {
                schemas,
                values,
                external,
            } => match (group, external) {
                (StoredGroup::Text(text), Some(table)) => table.encode(text.as_input()),
                (group, _) => group.canonicalize(schemas, values),
            },
            Self::Text(local) => Ok(StoredGroup::Text(resolve_group(
                group,
                &local.key_schemas,
                &local.values,
            )?)),
        }
    }
}

struct Shard {
    sender: Option<Sender<CountBatch>>,
    thread: Option<JoinHandle<io::Result<(ShardCounts, ShardSnapshot)>>>,
    /// Groups awaiting dispatch to this shard's thread.
    batch: CountBatch,
}

fn join_shard_error(shard: &mut Shard) -> io::Error {
    shard.sender = None;
    match shard.thread.take() {
        Some(thread) => match thread.join() {
            Ok(Ok(_)) => io::Error::other("summary shard exited without an error"),
            Ok(Err(error)) => error,
            Err(_) => io::Error::other("summary shard panicked"),
        },
        None => io::Error::other("summary shard joined twice"),
    }
}

fn dispatch_shard(shard: &mut Shard) -> io::Result<()> {
    let batch = std::mem::replace(&mut shard.batch, Vec::with_capacity(AGGREGATION_BATCH_KEYS));
    let sender = shard
        .sender
        .as_ref()
        .expect("shard accepts input until finalize");
    if sender.send(batch).is_err() {
        return Err(join_shard_error(shard));
    }
    Ok(())
}

/// Owns the shard threads so that dropping an aggregator mid-scan — an
/// execution error, a cancelled run — closes every channel and joins every
/// thread instead of leaking them. Kept separate from [`SummaryAggregator`]
/// so `finalize` can still move the aggregator's other fields out.
struct ShardPool {
    shards: Vec<Shard>,
}

impl Drop for ShardPool {
    fn drop(&mut self) {
        for shard in &mut self.shards {
            shard.sender = None;
            if let Some(thread) = shard.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

impl ShardPool {
    fn enqueue(&mut self, key: AggregationKey, count: usize) -> io::Result<()> {
        let index = (key.hash % self.shards.len() as u64) as usize;
        let shard = &mut self.shards[index];
        shard.batch.push((key.partition, key.group, count));
        if shard.batch.len() >= AGGREGATION_BATCH_KEYS {
            dispatch_shard(shard)?;
        }
        Ok(())
    }

    fn finish(&mut self) -> io::Result<Vec<(ShardCounts, ShardSnapshot)>> {
        // Close every input before waiting. Each join transfers both the
        // counts and the dictionary needed to interpret their local IDs.
        for shard in &mut self.shards {
            if !shard.batch.is_empty() {
                dispatch_shard(shard)?;
            }
            shard.sender = None;
        }
        self.shards
            .iter_mut()
            .map(|shard| {
                shard
                    .thread
                    .take()
                    .expect("active shard")
                    .join()
                    .map_err(|_| io::Error::other("summary shard panicked"))?
            })
            .collect()
    }
}

/// The identity state one shard interns its groups against.
///
/// The aggregation front end, off the scan thread: value interning,
/// key-schema registration, and the per-pattern schema candidates. Each
/// shard owns one, so its ids are local to the shard and schedule-dependent —
/// which is fine, because the ordering phase maps
/// them all into one canonical global domain before anything is ordered.
#[derive(Default)]
struct GroupStore {
    overflow: Option<Box<SortedRunCounts<Box<str>>>>,
    has_text: bool,
    values: ValueInterner,
    key_schemas: Vec<Vec<CompactString>>,
    pattern_schemas: BTreeMap<u64, Vec<u32>>,
}

fn encode_group(
    group: AggregationInput<'_>,
    schema: u32,
    mut rank: impl FnMut(&str) -> io::Result<u32>,
) -> io::Result<StoredGroup> {
    match group {
        AggregationInput::Surface(value) => Ok(StoredGroup::Surface(rank(&value)?)),
        AggregationInput::Unit(value) => Ok(StoredGroup::Unit(rank(value)?)),
        AggregationInput::Term(value) => Ok(StoredGroup::Term(rank(value)?)),
        AggregationInput::Key(fields) => {
            let mut values = Vec::with_capacity(fields.len());
            for field in fields {
                values.push(rank(&field.value)?);
            }
            Ok(StoredGroup::Key { schema, values })
        }
        AggregationInput::LexicalKey(fields) => {
            let mut values = Vec::with_capacity(fields.len());
            for field in fields {
                values.push(match &field.value {
                    LexicalProjectedKeyValue::Scalar(value) => {
                        StoredLexicalValue::Scalar(rank(value)?)
                    }
                    LexicalProjectedKeyValue::Segments(segments) => {
                        let mut interned = Vec::with_capacity(segments.len());
                        for segment in segments {
                            interned.push(rank(segment)?);
                        }
                        StoredLexicalValue::Segments(interned)
                    }
                });
            }
            Ok(StoredGroup::LexicalKey { schema, values })
        }
    }
}

struct TableRanks {
    vocabulary: CountTableVocabulary,
    schemas: Vec<Vec<CompactString>>,
}

struct TableLookup<'a> {
    ranks: &'a TableRanks,
    previous: Vec<ValueId>,
}

impl TableRanks {
    fn schema(&self, fields: &[impl NamedField]) -> io::Result<u32> {
        self.schemas
            .binary_search_by(|names| names.iter().cmp(fields.iter().map(NamedField::name)))
            .map_err(|_| io::Error::other("missing table key schema"))
            .and_then(|rank| {
                u32::try_from(rank).map_err(|_| io::Error::other("too many table schemas"))
            })
    }
}

impl TableLookup<'_> {
    fn encode(&mut self, group: AggregationInput<'_>) -> io::Result<StoredGroup> {
        let schema = match &group {
            AggregationInput::Key(fields) => self.ranks.schema(fields)?,
            AggregationInput::LexicalKey(fields) => self.ranks.schema(fields)?,
            _ => 0,
        };
        // Each field tends to repeat independently across nearby sentences.
        let mut position = 0;
        encode_group(group, schema, |value| {
            if position == self.previous.len() {
                self.previous.push(u32::MAX);
            }
            let hint = &mut self.previous[position];
            position += 1;
            *hint = self
                .ranks
                .vocabulary
                .rank_near(value, *hint)
                .map_err(io::Error::other)?;
            Ok(*hint)
        })
    }
}

fn vocabulary_policy(max_pending_keys: usize, merge_fan_in: usize) -> SpillPolicy {
    SpillPolicy {
        max_pending_keys,
        merge_fan_in,
        max_pending_bytes: 4 << 20,
    }
}

// Merge one sorted overflow run per shard with the bounded in-memory
// dictionaries. Each rank is assigned once, directly in the staged table.
fn stage_vocabulary(
    snapshots: &mut [ShardSnapshot],
    resident: Vec<Box<str>>,
    path: &Path,
    cancel: &CancellationFlag,
) -> io::Result<CountTableVocabulary> {
    let mut drains = Vec::new();
    for mut overflow in snapshots.iter_mut().filter_map(|s| s.overflow.take()) {
        overflow.set_cancellation(cancel.clone());
        let mut drain = overflow.into_sorted_drain()?;
        drains.push((drain.next_entry()?, drain));
    }
    let mut resident = resident.into_iter().peekable();
    let mut next = || -> io::Result<Option<Box<str>>> {
        if cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "vocabulary merge cancelled",
            ));
        }
        let candidate = drains
            .iter()
            .enumerate()
            .filter_map(|(i, (head, _))| head.as_ref().map(|(v, _)| (i, v)))
            .min_by_key(|(_, value)| *value);
        let Some((index, smallest)) = candidate else {
            return Ok(resident.next());
        };
        if resident.peek().is_some_and(|v| v < smallest) {
            return Ok(resident.next());
        }
        if resident.peek() == Some(smallest) {
            resident.next();
        }
        let (head, drain) = &mut drains[index];
        let (value, _) = std::mem::replace(head, drain.next_entry()?).expect("selected head");
        for (head, drain) in &mut drains[index + 1..] {
            if head.as_ref().is_some_and(|(v, _)| *v == value) {
                *head = drain.next_entry()?;
            }
        }
        Ok(Some(value))
    };
    CountTableVocabulary::stage(path, std::iter::from_fn(|| next().transpose()))
        .map_err(io::Error::other)
}

impl GroupStore {
    // Once frozen, a key must keep its original representation on every
    // subsequent visit, even when earlier occurrences have already spilled.
    fn knows_values(&self, group: &OwnedAggregationInput) -> bool {
        let known = |value: &str| self.values.values.contains(value);
        match group {
            OwnedAggregationInput::Surface(v) | OwnedAggregationInput::Unit(v) => known(v),
            OwnedAggregationInput::Term(v) => known(v),
            OwnedAggregationInput::Key(fields) => fields.iter().all(|f| known(&f.value)),
            OwnedAggregationInput::LexicalKey(fields) => fields.iter().all(|f| match &f.value {
                LexicalProjectedKeyValue::Scalar(v) => known(v),
                LexicalProjectedKeyValue::Segments(parts) => parts.iter().all(|v| known(v)),
            }),
        }
    }

    fn schema(&mut self, pattern_ordinal: u64, fields: &[impl NamedField]) -> io::Result<u32> {
        let candidates = self.pattern_schemas.entry(pattern_ordinal).or_default();
        let existing = candidates.iter().copied().find(|schema| {
            self.key_schemas[*schema as usize]
                .iter()
                .map(CompactString::as_str)
                .eq(fields.iter().map(|field| field.name().as_str()))
        });
        let schema = if let Some(schema) = existing {
            schema
        } else {
            let schema = u32::try_from(self.key_schemas.len())
                .map_err(|_| io::Error::other("summary key schema count exceeds u32"))?;
            self.key_schemas
                .push(fields.iter().map(|field| field.name().clone()).collect());
            candidates.push(schema);
            schema
        };
        Ok(schema)
    }

    fn store(
        &mut self,
        pattern_ordinal: u64,
        group: AggregationInput<'_>,
    ) -> io::Result<StoredGroup> {
        let schema = self.register_schema(pattern_ordinal, &group)?;
        encode_group(group, schema, |value| self.values.intern(value))
    }

    fn register_schema(&mut self, pattern: u64, group: &AggregationInput<'_>) -> io::Result<u32> {
        match group {
            AggregationInput::Key(fields) => self.schema(pattern, fields),
            AggregationInput::LexicalKey(fields) => self.schema(pattern, fields),
            _ => Ok(0),
        }
    }

    fn collect_overflow(
        &mut self,
        pattern: u64,
        group: &OwnedAggregationInput,
        policy: SpillPolicy,
        budget: &Arc<TempBudget>,
    ) -> io::Result<()> {
        let input = group.as_input();
        self.register_schema(pattern, &input)?;
        let values = match &mut self.overflow {
            Some(values) => values,
            None => self.overflow.insert(Box::new(SortedRunCounts::with_policy(
                policy,
                Arc::clone(budget),
            )?)),
        };
        let mut add = |value: &str| values.add(Box::from(value), 1);
        match input {
            AggregationInput::Surface(value) => add(&value),
            AggregationInput::Unit(value) | AggregationInput::Term(value) => add(value),
            AggregationInput::Key(fields) => fields.iter().try_for_each(|f| add(&f.value)),
            AggregationInput::LexicalKey(fields) => {
                fields.iter().try_for_each(|f| match &f.value {
                    LexicalProjectedKeyValue::Scalar(v) => add(v),
                    LexicalProjectedKeyValue::Segments(parts) => {
                        parts.iter().try_for_each(|v| add(v))
                    }
                })
            }
        }
    }
    fn into_snapshot(self) -> ShardSnapshot {
        ShardSnapshot {
            overflow: self.overflow,
            has_text: self.has_text,
            values: self.values.values.into_iter().collect(),
            key_schemas: self.key_schemas,
        }
    }
}

// Input contains one exact count per key, contiguous by partition. Never
// prune partial counts because a local runner-up can win after merging.
pub(crate) fn rank_counts<K, G>(
    mut drain: SortedDrain<K>,
    policy: SpillPolicy,
    budget: Arc<TempBudget>,
    top: Option<u64>,
    mut project: impl FnMut(K) -> io::Result<(SummaryPartition, G)>,
) -> io::Result<SortedDrain<SummaryOrder<G>>>
where
    K: Clone + Ord + Serialize + serde::de::DeserializeOwned,
    G: Clone + Ord + Serialize + serde::de::DeserializeOwned,
{
    let mut ordered = SortedRunCounts::with_policy(policy, budget)?;
    // Each key belongs to one shard. A key below its shard's
    // top K cannot reach the global top K of the partition.
    let limit = top
        .and_then(|k| usize::try_from(k).ok())
        .filter(|&k| k <= policy.max_pending_keys);
    let mut best = std::collections::BinaryHeap::<SummaryOrder<G>>::new();
    while let Some((key, count)) = drain.next_entry()? {
        let (partition, group) = project(key)?;
        let entry = SummaryOrder {
            partition,
            count,
            group,
        };
        let Some(k) = limit else {
            ordered.add(entry, 1)?;
            continue;
        };
        if best
            .peek()
            .is_some_and(|row| row.partition != entry.partition)
        {
            for row in best.drain() {
                ordered.add(row, 1)?;
            }
        }
        if best.len() < k {
            best.push(entry);
        } else if let Some(mut worst) = best.peek_mut()
            && entry < *worst
        {
            *worst = entry;
        }
    }
    for row in best {
        ordered.add(row, 1)?;
    }
    ordered.into_sorted_drain()
}

fn shard_thread(
    receiver: Receiver<CountBatch>,
    resident_key_limit: usize,
    merge_fan_in: usize,
    budget: Arc<TempBudget>,
    table: bool,
) -> io::Result<(ShardCounts, ShardSnapshot)> {
    let mut counts = SortedRunCounts::<SummaryKey>::with_policy(
        SpillPolicy {
            max_pending_bytes: if table { 8 << 20 } else { usize::MAX },
            max_pending_keys: resident_key_limit,
            merge_fan_in,
        },
        Arc::clone(&budget),
    )?;
    let mut store = GroupStore::default();
    for batch in receiver {
        for (partition, group, count) in batch {
            let group = if (!table && partition.sentence_ordinal().is_some())
                || !store.values.full(resident_key_limit)
                || store.knows_values(&group)
            {
                store.store(partition.pattern_ordinal, group.as_input())?
            } else {
                if table {
                    store.collect_overflow(
                        partition.pattern_ordinal,
                        &group,
                        vocabulary_policy(resident_key_limit, merge_fan_in),
                        &budget,
                    )?;
                }
                store.has_text = true;
                StoredGroup::Text(group)
            };
            counts.add(SummaryKey { partition, group }, count)?;
        }
    }
    Ok((counts, store.into_snapshot()))
}

struct CountedShards {
    counts: Vec<ShardCounts>,
    snapshots: Vec<ShardSnapshot>,
    policy: SpillPolicy,
    budget: Arc<TempBudget>,
}

impl CountedShards {
    fn resident_values(&self) -> io::Result<Vec<Box<str>>> {
        let mut values: Vec<_> = self
            .snapshots
            .iter()
            .flat_map(|s| s.values.iter().cloned())
            .collect();
        values.sort_unstable();
        values.dedup();
        u32::try_from(values.len()).map_err(|_| value_count_overflow())?;
        Ok(values)
    }

    fn schemas(&self) -> Vec<Vec<CompactString>> {
        let mut schemas: Vec<_> = self
            .snapshots
            .iter()
            .flat_map(|s| s.key_schemas.iter().cloned())
            .collect();
        schemas.sort_unstable();
        schemas.dedup();
        schemas
    }

    fn groups(
        self,
        key_schemas: Vec<Vec<CompactString>>,
        source: RankSource<'_>,
        cancellation: &CancellationFlag,
    ) -> io::Result<GroupRows> {
        let keys = rank_maps(self.snapshots, &key_schemas, source)?;
        let shards = order_shards(self.counts, keys, |counts, mut keys| {
            let mut ordered = SortedRunCounts::with_policy(self.policy, Arc::clone(&self.budget))?;
            ordered.set_cancellation(cancellation.clone());
            // The group-order counter sums duplicates after remapping.
            // A full merge in sentence order would be discarded here.
            counts.visit_partials(|key, count| {
                if cancellation.is_cancelled() {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "summary ordering cancelled",
                    ));
                }
                let SummaryScope::Sentence {
                    document_ordinal,
                    sentence_ordinal,
                } = key.partition.scope
                else {
                    return Err(io::Error::other(
                        "a count table requires per-sentence partitions",
                    ));
                };
                ordered.add(
                    GroupOrder {
                        pattern_ordinal: key.partition.pattern_ordinal,
                        group: keys.canonicalize(key.group)?,
                        document_ordinal,
                        sentence_ordinal,
                    },
                    count,
                )
            })?;
            ordered.finalize()?;
            Ok(ordered)
        })?;
        Ok(GroupRows {
            shards,
            budget: self.budget,
            key_schemas,
        })
    }
}

// The ordering pass borrows the staged vocabulary only until all shards
// have finished. Collect results in shard order, including the first error.
fn order_shards<'a, T: Send>(
    counts: Vec<ShardCounts>,
    keys: Vec<OrderKeys<'a>>,
    order: impl Fn(ShardCounts, OrderKeys<'a>) -> io::Result<T> + Sync,
) -> io::Result<Vec<T>> {
    if counts.len() != keys.len() {
        return Err(io::Error::other(
            "summary rank map count differs from shard count",
        ));
    }
    let inputs = counts.into_iter().zip(keys);
    if inputs.len() == 1 {
        return inputs.map(|(counts, keys)| order(counts, keys)).collect();
    }
    std::thread::scope(|scope| {
        let mut workers = Vec::with_capacity(inputs.len());
        for (counts, keys) in inputs {
            let order = &order;
            workers.push(
                std::thread::Builder::new()
                    .name("summary-order".into())
                    .spawn_scoped(scope, move || order(counts, keys))?,
            );
        }
        workers
            .into_iter()
            .map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("summary shard panicked")))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .collect()
    })
}

/// The counting shards a summary spills from and the runs each spill merge
/// combines. Neither changes the published rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpillLayout {
    pub shards: usize,
    pub merge_fan_in: usize,
}

impl SpillLayout {
    /// One shard merging two runs at a time: the narrowest layout.
    pub const MINIMUM: Self = Self {
        shards: 1,
        merge_fan_in: MIN_MERGE_FAN_IN,
    };

    /// `shards` shards, at least one, at the default merge fan-in.
    pub fn new(shards: usize) -> Self {
        Self {
            shards: shards.max(1),
            merge_fan_in: ScaleKnob::SummaryMergeFanIn.or(DEFAULT_MERGE_FAN_IN),
        }
    }

    /// Includes concurrent merges for `tallies` additional aggregation containers and one open drain per shard.
    pub fn files_open_at_once(self, tallies: usize) -> usize {
        self.shards * (self.merge_fan_in + 2) + tallies * (self.merge_fan_in + 1)
    }

    /// Reduces shards before merge fan-in, returning `None` if [`Self::MINIMUM`] with `tallies` cannot fit `available`.
    pub fn fit(self, tallies: usize, available: usize) -> Option<Self> {
        let narrower_shards = (1..=self.shards)
            .rev()
            .map(|shards| Self { shards, ..self });
        let narrower_merges = (MIN_MERGE_FAN_IN..self.merge_fan_in)
            .rev()
            .map(|merge_fan_in| Self {
                shards: 1,
                merge_fan_in,
            });
        narrower_shards
            .chain(narrower_merges)
            .find(|layout| layout.files_open_at_once(tallies) <= available)
    }
}

/// How the scan is currently counting.
///
/// Every run starts [`ScanMode::Inline`]: a bounded in-memory tally with no
/// threads, no channels, and no per-record cost beyond the map entry. The
/// moment the map reaches the resident-key limit — the same moment the
/// unsharded design would have spilled its first run — the workload has
/// demonstrated real aggregation cost, the shards are spawned, the tallies
/// migrate to them by key hash, and the scan continues sharded. A run whose
/// keys fit in memory therefore never pays for the machinery; on the
/// catalogs that motivated sharding the inline phase is a fraction of a
/// percent of the scan.
enum ScanMode {
    Inline(IndexMap<AggregationKey, usize, FxBuildHasher>),
    Sharded(ShardPool),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AggregationKey {
    hash: u64,
    partition: SummaryPartition,
    group: OwnedAggregationInput,
}

impl AggregationKey {
    pub(crate) fn new(partition: SummaryPartition, group: OwnedAggregationInput) -> Self {
        Self {
            hash: shard_hash(partition, &group),
            partition,
            group,
        }
    }

    pub(crate) fn partition(&self) -> SummaryPartition {
        self.partition
    }
    fn order(&self, count: usize) -> SummaryOrder<&OwnedAggregationInput> {
        SummaryOrder {
            partition: self.partition,
            count,
            group: &self.group,
        }
    }
}

impl Hash for AggregationKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

/// Scan-phase exact counts, sharded by group hash across a small pool of
/// counting threads once the workload spills. No caller-visible row is
/// available until [`SummaryAggregator::finalize`] completes both external
/// phases.
///
/// Each group lives on exactly one shard. All shards must agree on the
/// ordering representation before the final merge.
pub struct SummaryAggregator {
    spill_table_values: bool,
    mode: ScanMode,
    resident_key_limit: usize,
    merge_fan_in: usize,
    shard_count: usize,
    budget: Arc<TempBudget>,
}

impl SummaryAggregator {
    pub fn new(max_temp_bytes: u64, layout: SpillLayout) -> io::Result<Self> {
        Self::with_limits(
            resident_keys(),
            layout.merge_fan_in,
            max_temp_bytes,
            layout.shards,
        )
    }

    pub fn with_limits(
        resident_key_limit: usize,
        merge_fan_in: usize,
        max_temp_bytes: u64,
        shards: usize,
    ) -> io::Result<Self> {
        Ok(Self::from_budget(
            resident_key_limit,
            merge_fan_in,
            shards,
            TempBudget::new(max_temp_bytes),
        ))
    }

    fn from_budget(
        resident_key_limit: usize,
        merge_fan_in: usize,
        shards: usize,
        budget: TempBudget,
    ) -> Self {
        Self::with_shared_budget(resident_key_limit, merge_fan_in, shards, Arc::new(budget))
    }

    pub(crate) fn with_shared_budget(
        resident_key_limit: usize,
        merge_fan_in: usize,
        shards: usize,
        budget: Arc<TempBudget>,
    ) -> Self {
        Self {
            mode: ScanMode::Inline(IndexMap::default()),
            spill_table_values: false,
            resident_key_limit,
            merge_fan_in,
            shard_count: shards.max(1),
            budget,
        }
    }

    /// Spawns the shard pool and migrates the inline tallies to it by key
    /// hash when the inline buffer fills or a table needs local dictionaries.
    fn engage_shards(&mut self) -> io::Result<()> {
        let ScanMode::Inline(tallies) = &mut self.mode else {
            return Ok(());
        };
        let tallies = std::mem::take(tallies);
        // The limit is a total, not a per-shard grant: dividing it keeps the
        // scan's buffered-key footprint what it was unsharded, at the price
        // of each shard spilling proportionally earlier.
        let per_shard_limit = self.resident_key_limit.div_ceil(self.shard_count);
        let merge_fan_in = self.merge_fan_in;
        let mut pool = ShardPool { shards: Vec::new() };
        let table = self.spill_table_values;
        for _ in 0..self.shard_count {
            let (sender, receiver) = crossbeam_channel::bounded(SHARD_QUEUE_BATCHES);
            let shard_budget = Arc::clone(&self.budget);
            let thread = std::thread::Builder::new()
                .name("summary-shard".into())
                .spawn(move || {
                    shard_thread(receiver, per_shard_limit, merge_fan_in, shard_budget, table)
                })?;
            pool.shards.push(Shard {
                sender: Some(sender),
                thread: Some(thread),
                batch: Vec::with_capacity(AGGREGATION_BATCH_KEYS),
            });
        }
        for (key, count) in tallies {
            pool.enqueue(key, count)?;
        }
        self.mode = ScanMode::Sharded(pool);
        Ok(())
    }

    pub fn add(
        &mut self,
        partition: SummaryPartition,
        group: AggregationInput<'_>,
    ) -> io::Result<()> {
        self.add_counted(AggregationKey::new(partition, group.into_owned()), 1)
    }

    pub fn temp_budget(&self) -> Arc<TempBudget> {
        Arc::clone(&self.budget)
    }

    pub(crate) fn add_counted(&mut self, key: AggregationKey, added: usize) -> io::Result<()> {
        match &mut self.mode {
            ScanMode::Inline(tallies) => {
                let count = tallies.entry(key).or_insert(0);
                *count = count
                    .checked_add(added)
                    .ok_or_else(|| io::Error::other("summary count overflow"))?;
                if tallies.len() >= self.resident_key_limit {
                    self.engage_shards()?;
                }
            }
            ScanMode::Sharded(pool) => pool.enqueue(key, added)?,
        }
        Ok(())
    }

    pub fn finalize(self) -> io::Result<FinalizedSummary> {
        self.finish_counts(None)
    }

    pub(crate) fn finalize_top(self, top: Option<u64>) -> io::Result<RankedRows<FinalizedSummary>> {
        RankedRows::prepare(top, |limit| self.finish_counts(limit))
    }

    fn finish_counts(self, top: Option<u64>) -> io::Result<FinalizedSummary> {
        if let ScanMode::Inline(tallies) = self.mode {
            // No shard has seen a key. These exact counts already own their
            // values, so order them in place without interning or remapping.
            let rows = tallies.sorted_unstable_by(|a, &na, b, &nb| a.order(na).cmp(&b.order(nb)));
            return Ok(FinalizedSummary {
                shards: vec![CountStream::Resident(rows)],
                budget: self.budget,
                key_schemas: Vec::new(),
                values: Vec::new(),
            });
        }
        let counted = self.finish_scan()?;
        // A single shard with textual keys requires every shard to order ties by text.
        let values;
        let key_schemas;
        let keys = if counted.snapshots.iter().any(|s| s.has_text) {
            values = Vec::new();
            key_schemas = Vec::new();
            counted.snapshots.into_iter().map(OrderKeys::Text).collect()
        } else {
            values = counted.resident_values()?;
            key_schemas = counted.schemas();
            rank_maps(
                counted.snapshots,
                &key_schemas,
                RankSource::Resident(&values),
            )?
        };
        let shards = order_shards(counted.counts, keys, |counts, mut keys| {
            let rows = rank_counts(
                counts.into_sorted_drain()?,
                counted.policy,
                Arc::clone(&counted.budget),
                top,
                |key| Ok((key.partition, keys.canonicalize(key.group)?)),
            )?;
            Ok(CountStream::Shard(Box::new(rows)))
        })?;
        Ok(FinalizedSummary {
            shards,
            budget: counted.budget,
            key_schemas,
            values,
        })
    }

    /// Finalizes a `--by-document` aggregation for a count table: each
    /// pattern's groups in ling's key order, each group's documents in order.
    /// Once `cancellation` is raised, this and the returned groups' visit
    /// fail with [`io::ErrorKind::Interrupted`] within a bounded number of
    /// records.
    pub fn finalize_by_group(self, cancellation: &CancellationFlag) -> io::Result<FinalizedGroups> {
        let counted = self.finish_scan()?;
        let values = counted.resident_values()?;
        let schemas = counted.schemas();
        let rows = counted.groups(schemas, RankSource::Resident(&values), cancellation)?;
        Ok(FinalizedGroups { rows, values })
    }

    fn finish_scan(mut self) -> io::Result<CountedShards> {
        self.engage_shards()?;
        let ScanMode::Sharded(mut pool) = self.mode else {
            return Err(io::Error::other("summary scan failed to engage its shards"));
        };
        let (counts, snapshots) = pool.finish()?.into_iter().unzip();
        Ok(CountedShards {
            counts,
            snapshots,
            budget: self.budget,
            policy: SpillPolicy {
                max_pending_bytes: usize::MAX,
                max_pending_keys: self.resident_key_limit.div_ceil(self.shard_count),
                merge_fan_in: self.merge_fan_in,
            },
        })
    }
}

pub(crate) struct TableAggregation<'a> {
    destination: &'a Path,
    summary: SummaryAggregator,
}

impl<'a> TableAggregation<'a> {
    pub(crate) fn new(max_temp_bytes: u64, layout: SpillLayout, destination: &'a Path) -> Self {
        let directory = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let budget = TempBudget::new(max_temp_bytes).with_spill_directory(directory.to_owned());
        let mut summary = SummaryAggregator::from_budget(
            resident_keys(),
            layout.merge_fan_in,
            layout.shards,
            budget,
        );
        summary.spill_table_values = true;
        Self {
            destination,
            summary,
        }
    }

    pub(crate) fn destination(&self) -> &'a Path {
        self.destination
    }

    pub(crate) fn counts_mut(&mut self) -> &mut SummaryAggregator {
        &mut self.summary
    }

    pub(crate) fn temp_budget(&self) -> Arc<TempBudget> {
        self.summary.temp_budget()
    }

    pub(crate) fn finalize(
        self,
        cancellation: &CancellationFlag,
    ) -> io::Result<(GroupRows, CountTableVocabulary)> {
        let path = self.destination;
        let mut counted = self.summary.finish_scan()?;
        let values = counted.resident_values()?;
        let schemas = counted.schemas();
        if counted.snapshots.iter().any(|s| s.has_text) {
            let ranks = TableRanks {
                vocabulary: stage_vocabulary(&mut counted.snapshots, values, path, cancellation)?,
                schemas: schemas.clone(),
            };
            let rows = counted.groups(schemas, RankSource::Staged(&ranks), cancellation)?;
            Ok((rows, ranks.vocabulary))
        } else {
            let rows = counted.groups(schemas, RankSource::Resident(&values), cancellation)?;
            let vocabulary = CountTableVocabulary::stage(path, values.into_iter().map(Ok))
                .map_err(io::Error::other)?;
            Ok((rows, vocabulary))
        }
    }
}

fn rank_maps<'a>(
    snapshots: Vec<ShardSnapshot>,
    key_schemas: &[Vec<CompactString>],
    source: RankSource<'a>,
) -> io::Result<Vec<OrderKeys<'a>>> {
    let mut orders = Vec::with_capacity(snapshots.len());
    for snapshot in snapshots {
        let value_ranks = snapshot
            .values
            .iter()
            .map(|value| match source {
                RankSource::Staged(ranks) => ranks.vocabulary.rank(value).map_err(io::Error::other),
                RankSource::Resident(values) => values
                    .binary_search(value)
                    .map_err(|_| {
                        io::Error::other("summary value is absent from the canonical table")
                    })
                    .and_then(|rank| ValueId::try_from(rank).map_err(|_| value_count_overflow())),
            })
            .collect::<io::Result<Vec<_>>>()?;
        let schema_remap = snapshot
            .key_schemas
            .iter()
            .map(|schema| {
                key_schemas
                    .binary_search(schema)
                    .map_err(|_| {
                        io::Error::other("summary key schema is absent from the canonical table")
                    })
                    .and_then(|index| {
                        u32::try_from(index).map_err(|_| {
                            io::Error::other("canonical summary key schema count exceeds u32")
                        })
                    })
            })
            .collect::<io::Result<Vec<_>>>()?;
        orders.push(OrderKeys::Ranks {
            external: match source {
                RankSource::Resident(_) => None,
                RankSource::Staged(ranks) => Some(TableLookup {
                    ranks,
                    previous: Vec::new(),
                }),
            },
            schemas: schema_remap,
            values: value_ranks,
        });
    }
    Ok(orders)
}

enum CountStream {
    Resident(indexmap::map::IntoIter<AggregationKey, usize>),
    Shard(Box<SortedDrain<SummaryOrder<StoredGroup>>>),
}

impl CountStream {
    fn next(&mut self) -> io::Result<Option<SummaryOrder<StoredGroup>>> {
        match self {
            Self::Resident(rows) => Ok(rows.next().map(|(key, count)| SummaryOrder {
                partition: key.partition,
                count,
                group: StoredGroup::Text(key.group),
            })),
            Self::Shard(drain) => Ok(drain.next_entry()?.map(|(entry, _)| entry)),
        }
    }
}

/// Fully scanned, merged, and ordered exact summary ready for publication.
pub struct FinalizedSummary {
    /// Each shard's ordered half. The partition is disjoint by key and every
    /// stream is sorted by [`SummaryOrder`]'s own order, so the published
    /// order is their plain merge.
    shards: Vec<CountStream>,
    budget: Arc<TempBudget>,
    key_schemas: Vec<Vec<CompactString>>,
    /// Every distinct projected value, indexed by lexicographic rank — which is
    /// the identity the ordering phase's records carry.
    values: Vec<Box<str>>,
}

/// An error from reading spill storage or invoking the caller's visitor.
#[derive(Debug)]
pub enum VisitError<E> {
    Storage(io::Error),
    Visitor(E),
}

impl<E> From<io::Error> for VisitError<E> {
    fn from(error: io::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<VisitError<std::convert::Infallible>> for io::Error {
    fn from(error: VisitError<std::convert::Infallible>) -> Self {
        match error {
            VisitError::Storage(error) => error,
            VisitError::Visitor(never) => match never {},
        }
    }
}

impl From<VisitError<io::Error>> for io::Error {
    fn from(error: VisitError<io::Error>) -> Self {
        match error {
            VisitError::Storage(error) | VisitError::Visitor(error) => error,
        }
    }
}

/// A finalized summary's rows in publication order.
pub trait SummaryRows {
    /// Calls `visitor` with each row ranked at most `top` within its
    /// partition and returns the number of rows visited. Consumes the rows: a
    /// second call visits no rows.
    fn visit<E>(
        &mut self,
        top: Option<u64>,
        visitor: impl FnMut(SummaryRow) -> Result<(), E>,
    ) -> Result<u64, VisitError<E>>;
}

// A pruned stream can only be published with the limit used to prepare it.
// Complete summaries remain available for late selection during replay.
pub(crate) struct RankedRows<R> {
    rows: R,
    top: Option<u64>,
}

impl<R: SummaryRows> RankedRows<R> {
    pub(crate) fn prepare(
        top: Option<u64>,
        build: impl FnOnce(Option<u64>) -> io::Result<R>,
    ) -> io::Result<Self> {
        Ok(Self {
            rows: build(top)?,
            top,
        })
    }

    pub(crate) fn source(&self) -> &R {
        &self.rows
    }

    pub(crate) fn visit<E>(
        &mut self,
        visitor: impl FnMut(SummaryRow) -> Result<(), E>,
    ) -> Result<u64, VisitError<E>> {
        self.rows.visit(self.top, visitor)
    }
}

impl SummaryRows for FinalizedSummary {
    fn visit<E>(
        &mut self,
        top: Option<u64>,
        visitor: impl FnMut(SummaryRow) -> Result<(), E>,
    ) -> Result<u64, VisitError<E>> {
        Self::visit(self, top, visitor)
    }
}

impl FinalizedSummary {
    pub(crate) fn ranked(self, top: Option<u64>) -> RankedRows<Self> {
        RankedRows { rows: self, top }
    }

    pub fn peak_temp_bytes(&self) -> u64 {
        self.budget.peak_used_bytes()
    }

    /// Merges the shards' ordered streams and walks the global order once.
    /// Consumes the streams: a second call sees nothing.
    pub fn visit<E>(
        &mut self,
        top: Option<u64>,
        mut visitor: impl FnMut(SummaryRow) -> Result<(), E>,
    ) -> Result<u64, VisitError<E>> {
        let mut drains = std::mem::take(&mut self.shards);
        let mut heads = Vec::with_capacity(drains.len());
        for drain in &mut drains {
            heads.push(drain.next()?);
        }
        let mut current_partition = None;
        let mut rank = 0_u64;
        let mut emitted = 0_u64;
        // The selection is a scan over at most `shards` heads. Two heads never
        // tie: a tie would need one (partition, count, group) on two shards,
        // and a group lives on exactly one.
        while let Some(next) = heads
            .iter()
            .enumerate()
            .filter_map(|(index, head)| head.as_ref().map(|entry| (index, entry)))
            .min_by(|(_, left), (_, right)| left.cmp(right))
            .map(|(index, _)| index)
        {
            let entry = heads[next].take().expect("selected head exists");
            heads[next] = drains[next].next()?;
            if current_partition != Some(entry.partition) {
                current_partition = Some(entry.partition);
                rank = 0;
            }
            rank = rank
                .checked_add(1)
                .ok_or_else(|| io::Error::other("summary rank overflow"))?;
            if top.is_some_and(|limit| rank > limit) {
                continue;
            }
            let count = u64::try_from(entry.count)
                .map_err(|_| io::Error::other("summary count exceeds u64"))?;
            visitor(SummaryRow {
                partition: entry.partition,
                rank,
                group: resolve_group(entry.group, &self.key_schemas, &self.values)?.into_group(),
                count,
            })
            .map_err(VisitError::Visitor)?;
            emitted = emitted
                .checked_add(1)
                .ok_or_else(|| io::Error::other("summary row count overflow"))?;
        }
        Ok(emitted)
    }
}

fn resolve_group(
    group: StoredGroup,
    key_schemas: &[Vec<CompactString>],
    interned: &[Box<str>],
) -> io::Result<OwnedAggregationInput> {
    #[cfg(feature = "bench-instrumentation")]
    if !matches!(&group, StoredGroup::Text(_)) {
        lingrep_core::pipeline_work::add(
            lingrep_core::pipeline_work::Counter::SummaryKeysExpanded,
            1,
        );
    }
    match group {
        StoredGroup::Text(text) => Ok(text),
        StoredGroup::Surface(value) => Ok(OwnedAggregationInput::Surface(resolve_value(
            value, interned,
        )?)),
        StoredGroup::Unit(value) => {
            Ok(OwnedAggregationInput::Unit(resolve_value(value, interned)?))
        }
        StoredGroup::Term(value) => Ok(OwnedAggregationInput::Term(
            resolve_value(value, interned)?.into(),
        )),
        StoredGroup::Key { schema, values } => {
            let names = key_schemas
                .get(schema as usize)
                .ok_or_else(|| io::Error::other("summary key schema is out of range"))?;
            if names.len() != values.len() {
                return Err(io::Error::other("summary key schema width mismatch"));
            }
            let mut fields = Vec::with_capacity(values.len());
            for (name, value) in names.iter().zip(values) {
                fields.push(ProjectedKeyField {
                    name: name.clone(),
                    value: resolve_value(value, interned)?,
                });
            }
            Ok(OwnedAggregationInput::Key(fields))
        }
        StoredGroup::LexicalKey { schema, values } => {
            let names = key_schemas
                .get(schema as usize)
                .ok_or_else(|| io::Error::other("summary lexical key schema is out of range"))?;
            if names.len() != values.len() {
                return Err(io::Error::other(
                    "summary lexical key schema width mismatch",
                ));
            }
            let mut fields = Vec::with_capacity(values.len());
            for (name, value) in names.iter().zip(values) {
                fields.push(LexicalProjectedKeyField {
                    name: name.clone(),
                    value: match value {
                        StoredLexicalValue::Scalar(value) => {
                            LexicalProjectedKeyValue::Scalar(resolve_value(value, interned)?)
                        }
                        StoredLexicalValue::Segments(segments) => {
                            let mut resolved = Vec::with_capacity(segments.len());
                            for segment in segments {
                                resolved.push(resolve_value(segment, interned)?);
                            }
                            LexicalProjectedKeyValue::Segments(resolved)
                        }
                    },
                });
            }
            Ok(OwnedAggregationInput::LexicalKey(fields))
        }
    }
}

pub enum GroupEvent<'a> {
    /// A new entry. `schema` indexes [`FinalizedGroups::schemas`]; `words`
    /// encode the key as [`lingrep_corpus::CountTableWriter::begin_entry`]
    /// takes it.
    Entry {
        pattern_ordinal: u64,
        schema: u32,
        words: &'a [u32],
    },
    /// The entry's occurrences in one sentence; sentences arrive in
    /// ascending order.
    Sentence {
        document_ordinal: u64,
        sentence_ordinal: u64,
        count: u64,
    },
}

pub struct FinalizedGroups {
    rows: GroupRows,
    values: Vec<Box<str>>,
}

impl FinalizedGroups {
    pub fn peak_temp_bytes(&self) -> u64 {
        self.rows.budget.peak_used_bytes()
    }

    /// The vocabulary key words index, in lexicographic order.
    pub fn values(&self) -> &[Box<str>] {
        &self.values
    }

    pub fn schemas(&self) -> Vec<lingrep_corpus::GroupSchema> {
        self.rows.schemas()
    }

    /// Reports each entry before its sentences. Consumes the ordered streams.
    pub fn visit<E>(
        &mut self,
        visitor: impl FnMut(GroupEvent<'_>) -> Result<(), E>,
    ) -> Result<(), VisitError<E>> {
        self.rows.visit(visitor)
    }
}

pub(crate) struct GroupRows {
    shards: Vec<SortedRunCounts<GroupOrder>>,
    budget: Arc<TempBudget>,
    key_schemas: Vec<Vec<CompactString>>,
}

impl GroupRows {
    /// Surface, unit and term, then each key schema as a key, then each as
    /// a lexical key.
    pub fn schemas(&self) -> Vec<lingrep_corpus::GroupSchema> {
        use lingrep_corpus::{GroupKind, GroupSchema};
        let named = |kind| {
            self.key_schemas.iter().map(move |names| GroupSchema {
                kind,
                names: names.iter().map(ToString::to_string).collect(),
            })
        };
        [GroupKind::Surface, GroupKind::Unit, GroupKind::Term]
            .into_iter()
            .map(|kind| GroupSchema {
                kind,
                names: Vec::new(),
            })
            .chain(named(GroupKind::Key))
            .chain(named(GroupKind::LexicalKey))
            .collect()
    }

    fn encode(&self, group: &StoredGroup, words: &mut Vec<u32>) -> io::Result<u32> {
        let schemas = u32::try_from(self.key_schemas.len())
            .map_err(|_| io::Error::other("key schema count exceeds u32"))?;
        words.clear();
        Ok(match group {
            StoredGroup::Text(_) => {
                return Err(io::Error::other(
                    "count table requires per-sentence partitions",
                ));
            }
            StoredGroup::Surface(value) => {
                words.push(*value);
                0
            }
            StoredGroup::Unit(value) => {
                words.push(*value);
                1
            }
            StoredGroup::Term(value) => {
                words.push(*value);
                2
            }
            StoredGroup::Key { schema, values } => {
                words.extend_from_slice(values);
                3 + schema
            }
            StoredGroup::LexicalKey { schema, values } => {
                for value in values {
                    match value {
                        StoredLexicalValue::Scalar(value) => words.extend([0, *value]),
                        StoredLexicalValue::Segments(segments) => {
                            let marker = u32::try_from(segments.len() + 1)
                                .map_err(|_| io::Error::other("list field exceeds u32"))?;
                            words.push(marker);
                            words.extend_from_slice(segments);
                        }
                    }
                }
                3 + schemas + schema
            }
        })
    }

    /// Merges the shards' streams and reports each entry once, before its
    /// documents. Groups that compare equal are one entry, whichever key
    /// form each occurrence had. Consumes the streams.
    pub fn visit<E>(
        &mut self,
        mut visitor: impl FnMut(GroupEvent<'_>) -> Result<(), E>,
    ) -> Result<(), VisitError<E>> {
        let mut drains = Vec::with_capacity(self.shards.len());
        for counts in self.shards.drain(..) {
            drains.push(counts.into_sorted_drain()?);
        }
        let mut heads = Vec::with_capacity(drains.len());
        for drain in &mut drains {
            heads.push(drain.next_entry()?);
        }
        let mut current: Option<(u64, StoredGroup)> = None;
        let mut words = Vec::new();
        while let Some(next) = heads
            .iter()
            .enumerate()
            .filter_map(|(index, head)| head.as_ref().map(|(entry, _)| (index, entry)))
            .min_by(|(_, left), (_, right)| left.cmp(right))
            .map(|(index, _)| index)
        {
            let (entry, count) = heads[next].take().expect("selected head exists");
            heads[next] = drains[next].next_entry()?;
            let same = current.as_ref().is_some_and(|(pattern, group)| {
                *pattern == entry.pattern_ordinal && *group == entry.group
            });
            if !same {
                let schema = self.encode(&entry.group, &mut words)?;
                visitor(GroupEvent::Entry {
                    pattern_ordinal: entry.pattern_ordinal,
                    schema,
                    words: &words,
                })
                .map_err(VisitError::Visitor)?;
                current = Some((entry.pattern_ordinal, entry.group));
            }
            visitor(GroupEvent::Sentence {
                document_ordinal: entry.document_ordinal,
                sentence_ordinal: entry.sentence_ordinal,
                count: count as u64,
            })
            .map_err(VisitError::Visitor)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum SlotCount {
    Matches,
    SentencesMatched,
}

type SlotCountKey = (u32, u64, SlotCount);

#[derive(Clone, Copy, Debug, Default)]
struct SlotTotals {
    sentences: u64,
    tokens: u64,
}

struct SlotTally {
    totals: Vec<SlotTotals>,
    counts: SortedRunCounts<SlotCountKey>,
    matched: Vec<(u64, usize)>,
}

impl SlotTally {
    fn new(
        slots: usize,
        resident_key_limit: usize,
        merge_fan_in: usize,
        budget: Arc<TempBudget>,
    ) -> io::Result<Self> {
        if u32::try_from(slots).is_err() {
            return Err(io::Error::other("slot count exceeds u32"));
        }
        Ok(Self {
            totals: vec![SlotTotals::default(); slots],
            counts: SortedRunCounts::with_policy(
                SpillPolicy {
                    max_pending_bytes: usize::MAX,
                    max_pending_keys: resident_key_limit,
                    merge_fan_in,
                },
                budget,
            )?,
            matched: Vec::new(),
        })
    }

    fn observe(
        &mut self,
        slots: &[u32],
        tokens: usize,
        matched_patterns: impl Iterator<Item = (u64, usize)>,
    ) -> io::Result<()> {
        let overflow = || io::Error::other("per-slot count overflow");
        let tokens = tokens as u64;
        for &slot in slots {
            let totals = &mut self.totals[slot as usize];
            totals.sentences = totals.sentences.checked_add(1).ok_or_else(overflow)?;
            totals.tokens = totals.tokens.checked_add(tokens).ok_or_else(overflow)?;
        }
        for group in lingrep_corpus::weighted_pattern_counts(&mut self.matched, matched_patterns) {
            let (pattern, count) = group?;
            for &slot in slots {
                self.counts
                    .add((slot, pattern, SlotCount::Matches), count)?;
                self.counts
                    .add((slot, pattern, SlotCount::SentencesMatched), 1)?;
            }
        }
        Ok(())
    }

    fn into_drain<'a>(
        self,
        published: &[u64],
        pattern_names: &'a [&'a str],
    ) -> io::Result<SlotDrain<'a>> {
        let mut published = published.to_vec();
        published.sort_unstable();
        Ok(SlotDrain {
            totals: self.totals,
            next_slot: 0,
            drain: self.counts.into_sorted_drain()?,
            pending: None,
            published,
            pattern_names,
        })
    }
}

#[cfg(test)]
#[test]
fn weighted_groups_count_each_sentence_once_in_overlapping_slots() {
    for limit in [1, 16] {
        let mut tally = SlotTally::new(2, limit, 2, Arc::new(TempBudget::new(u64::MAX))).unwrap();
        tally
            .observe(&[0, 1], 4, [(1, 3), (0, 5), (1, 500_000)].into_iter())
            .unwrap();
        assert_eq!(tally.matched.len(), 3);
        tally
            .observe(&[0], 1, [(1, 1), (0, 0)].into_iter())
            .unwrap();
        let mut drain = tally.into_drain(&[0, 1], &["a", "b"]).unwrap();
        for (matches, sentences) in [(500_004, 2), (500_003, 1)] {
            let (_, totals, counts) = drain.next_slot().unwrap().unwrap();
            assert_eq!(totals.sentences, sentences);
            assert_eq!((counts[0].matches, counts[0].sentences_matched), (5, 1));
            assert_eq!(
                (counts[1].matches, counts[1].sentences_matched),
                (matches, sentences)
            );
        }
    }
}

struct SlotDrain<'a> {
    totals: Vec<SlotTotals>,
    next_slot: usize,
    drain: SortedDrain<SlotCountKey>,
    pending: Option<(SlotCountKey, usize)>,
    published: Vec<u64>,
    pattern_names: &'a [&'a str],
}

impl SlotDrain<'_> {
    fn next_slot(&mut self) -> io::Result<Option<(usize, SlotTotals, Vec<PatternCount>)>> {
        while self.next_slot < self.totals.len() {
            let slot = self.next_slot;
            self.next_slot += 1;
            let totals = self.totals[slot];
            if totals.sentences == 0 {
                continue;
            }
            let mut patterns = Vec::with_capacity(self.published.len());
            for index in 0..self.published.len() {
                let ordinal = self.published[index];
                let mut count = PatternCount {
                    pattern: (*self.pattern_names.get(ordinal as usize).ok_or_else(|| {
                        io::Error::other("published pattern ordinal is out of range")
                    })?)
                    .to_owned(),
                    matches: 0,
                    sentences_matched: 0,
                };
                while let Some(((entry_slot, pattern, kind), value)) = self.peek()? {
                    if (entry_slot as usize, pattern) > (slot, ordinal) {
                        break;
                    }
                    self.pending = None;
                    if (entry_slot as usize, pattern) < (slot, ordinal) {
                        continue;
                    }
                    let value = value as u64;
                    match kind {
                        SlotCount::Matches => count.matches = value,
                        SlotCount::SentencesMatched => count.sentences_matched = value,
                    }
                }
                patterns.push(count);
            }
            return Ok(Some((slot, totals, patterns)));
        }
        Ok(None)
    }

    fn peek(&mut self) -> io::Result<Option<(SlotCountKey, usize)>> {
        if self.pending.is_none() {
            self.pending = self.drain.next_entry()?;
        }
        Ok(self.pending)
    }
}

type GroupingCoverageKey = (Option<u64>, u64, bool);

pub(crate) struct GroupingTally {
    counts: SortedRunCounts<GroupingCoverageKey>,
    by_document: bool,
}

impl GroupingTally {
    pub(crate) fn new(
        published: impl Iterator<Item = u64>,
        by_document: bool,
        merge_fan_in: usize,
        budget: Arc<TempBudget>,
    ) -> io::Result<Self> {
        let mut counts = SortedRunCounts::with_policy(
            SpillPolicy {
                max_pending_bytes: usize::MAX,
                max_pending_keys: resident_keys(),
                merge_fan_in,
            },
            budget,
        )?;
        for pattern in published {
            counts.add((None, pattern, false), 0)?;
        }
        Ok(Self {
            counts,
            by_document,
        })
    }

    /// Records `records` records of `partition`, all grouped or all not.
    pub(crate) fn observe(
        &mut self,
        partition: SummaryPartition,
        grouped: bool,
        records: usize,
    ) -> io::Result<()> {
        self.counts
            .add((None, partition.pattern_ordinal, grouped), records)?;
        if self.by_document {
            let document = partition
                .document_ordinal()
                .ok_or_else(|| io::Error::other("grouping coverage requires a document ordinal"))?;
            self.counts.add(
                (Some(document), partition.pattern_ordinal, grouped),
                records,
            )?;
        }
        Ok(())
    }

    pub(crate) fn into_records(self) -> io::Result<GroupingCoverageRows> {
        Ok(GroupingCoverageRows {
            drain: self.counts.into_sorted_drain()?,
            pending: None,
        })
    }
}

pub(crate) struct GroupingCoverageRows {
    drain: SortedDrain<GroupingCoverageKey>,
    pending: Option<(GroupingCoverageKey, usize)>,
}

impl GroupingCoverageRows {
    pub(crate) fn take_partition(
        &mut self,
        document: Option<u64>,
        names: &[&str],
    ) -> io::Result<Vec<PatternGroupingCoverage>> {
        let mut rows: Vec<PatternGroupingCoverage> = Vec::new();
        let mut current_pattern = None;
        loop {
            if self.pending.is_none() {
                self.pending = self.drain.next_entry()?;
            }
            let Some(((entry_document, pattern, grouped), count)) = self.pending else {
                break;
            };
            if entry_document > document {
                break;
            }
            if entry_document < document {
                return Err(io::Error::other(
                    "grouping coverage document is out of order",
                ));
            }
            self.pending = None;
            if current_pattern != Some(pattern) {
                rows.push(PatternGroupingCoverage {
                    pattern: names
                        .get(pattern as usize)
                        .ok_or_else(|| {
                            io::Error::other("grouping coverage pattern is out of range")
                        })?
                        .to_string(),
                    ..Default::default()
                });
                current_pattern = Some(pattern);
            }
            let row = rows
                .last_mut()
                .ok_or_else(|| io::Error::other("grouping coverage row is absent"))?;
            let count = u64::try_from(count)
                .map_err(|_| io::Error::other("grouping coverage count overflow"))?;
            row.records_presented = row
                .records_presented
                .checked_add(count)
                .ok_or_else(|| io::Error::other("grouping coverage count overflow"))?;
            if grouped {
                row.records_grouped = count;
            } else {
                row.records_unkeyed = count;
            }
        }
        Ok(rows)
    }
}

pub(crate) struct SectionLabels {
    pub(crate) names: Vec<String>,
    pub(crate) membership: SectionMembership,
    pub(crate) budget: Arc<TempBudget>,
}

pub(crate) enum SectionMembership {
    Bitmaps {
        covered: Vec<roaring::RoaringTreemap>,
        active: Vec<u32>,
    },
    Spans(Box<lingrep_corpus::SectionSpans>),
}

impl SectionLabels {
    pub(crate) fn from_bitmaps(
        labels: Vec<(String, roaring::RoaringTreemap)>,
        budget: Arc<TempBudget>,
    ) -> Self {
        let (names, covered) = labels.into_iter().unzip();
        Self {
            names,
            membership: SectionMembership::Bitmaps {
                covered,
                active: Vec::new(),
            },
            budget,
        }
    }

    fn active_slots(&mut self, sentence: u64) -> io::Result<&[u32]> {
        match &mut self.membership {
            SectionMembership::Spans(spans) => spans.active_slots(sentence),
            SectionMembership::Bitmaps { covered, active } => {
                active.clear();
                for (slot, bitmap) in (0u32..).zip(covered) {
                    if bitmap.contains(sentence) {
                        active.push(slot);
                    }
                }
                Ok(active)
            }
        }
    }
}

/// Counts matches per section label, followed by an unlabelled slot.
pub struct SectionTally {
    labels: SectionLabels,
    tally: SlotTally,
}

impl SectionTally {
    /// `labels` pairs each section label with the corpus sentence ordinals it
    /// covers; spilled runs reserve from `budget`.
    pub fn new(
        labels: Vec<(String, roaring::RoaringTreemap)>,
        merge_fan_in: usize,
        budget: Arc<TempBudget>,
    ) -> io::Result<Self> {
        Self::with_limits(labels, resident_keys(), merge_fan_in, budget)
    }

    pub fn with_limits(
        labels: Vec<(String, roaring::RoaringTreemap)>,
        resident_key_limit: usize,
        merge_fan_in: usize,
        budget: Arc<TempBudget>,
    ) -> io::Result<Self> {
        Self::from_labels(
            SectionLabels::from_bitmaps(labels, budget),
            resident_key_limit,
            merge_fan_in,
        )
    }

    pub(crate) fn from_labels(
        labels: SectionLabels,
        resident_key_limit: usize,
        merge_fan_in: usize,
    ) -> io::Result<Self> {
        Ok(Self {
            tally: SlotTally::new(
                labels.names.len() + 1,
                resident_key_limit,
                merge_fan_in,
                Arc::clone(&labels.budget),
            )?,
            labels,
        })
    }

    /// Counts one admitted sentence under every label covering
    /// it, or under the unlabelled slot, with one pattern ordinal per
    /// published match. Sentences must arrive in corpus order.
    pub fn observe(
        &mut self,
        sentence: u64,
        _document: u64,
        tokens: usize,
        matched_patterns: impl Iterator<Item = u64>,
    ) -> io::Result<()> {
        self.observe_counts(
            sentence,
            tokens,
            matched_patterns.map(|ordinal| (ordinal, 1)),
        )
    }

    pub(crate) fn observe_counts(
        &mut self,
        sentence: u64,
        tokens: usize,
        matched_patterns: impl Iterator<Item = (u64, usize)>,
    ) -> io::Result<()> {
        let unlabelled = [self.labels.names.len() as u32];
        let active = self.labels.active_slots(sentence)?;
        let slots = if active.is_empty() {
            &unlabelled
        } else {
            active
        };
        self.tally.observe(slots, tokens, matched_patterns)
    }

    /// Merges any spilled runs and returns the records in slot order, one per
    /// slot with at least one admitted sentence. `published` lists the pattern
    /// ordinals to report, each named by `pattern_names[ordinal]`.
    pub fn into_records<'a>(
        self,
        published: &[u64],
        pattern_names: &'a [&'a str],
    ) -> io::Result<SectionRecords<'a>> {
        Ok(SectionRecords {
            labels: self.labels.names,
            slots: self.tally.into_drain(published, pattern_names)?,
        })
    }
}

pub struct SectionRecords<'a> {
    labels: Vec<String>,
    slots: SlotDrain<'a>,
}

impl SectionRecords<'_> {
    pub fn next_record(&mut self) -> io::Result<Option<SectionData>> {
        Ok(self
            .slots
            .next_slot()?
            .map(|(slot, totals, patterns)| SectionData {
                label: self.labels.get(slot).cloned(),
                sentences_admitted: totals.sentences,
                tokens_admitted: totals.tokens,
                patterns,
                pattern_metadata: None,
            }))
    }
}

/// Counts matches per metadata value in first-occurrence order, followed by a slot for documents without values.
pub struct MetadataValueTally {
    key: String,
    tally: lingrep_corpus::MetadataTally,
}

impl MetadataValueTally {
    /// `documents` lists each document's corpus sentence range and its values
    /// for `key`, in corpus order. A document with no value lists none.
    /// The value index and totals share the spill budget.
    pub fn new(
        key: String,
        documents: impl IntoIterator<Item = (std::ops::Range<u64>, Vec<String>)>,
        merge_fan_in: usize,
        budget: Arc<TempBudget>,
    ) -> io::Result<Self> {
        Self::with_limits(key, documents, resident_keys(), merge_fan_in, budget)
    }

    pub fn with_limits(
        key: String,
        documents: impl IntoIterator<Item = (std::ops::Range<u64>, Vec<String>)>,
        resident_key_limit: usize,
        merge_fan_in: usize,
        budget: Arc<TempBudget>,
    ) -> io::Result<Self> {
        let mut index = lingrep_corpus::MetadataIndex::new(
            metadata_policy(resident_key_limit, merge_fan_in),
            budget,
            CancellationFlag::new(),
        )?;
        for (id, (range, values)) in documents.into_iter().enumerate() {
            index.add_document(id as u64, range, values)?;
        }
        Self::from_index(key, index, merge_fan_in)
    }

    pub(crate) fn from_index(
        key: String,
        index: lingrep_corpus::MetadataIndex,
        merge_fan_in: usize,
    ) -> io::Result<Self> {
        Ok(Self {
            key,
            tally: index.into_sentence_tally(merge_fan_in)?,
        })
    }

    /// Counts one admitted sentence under each value of its document, or
    /// under the no-value slot, with one pattern ordinal per published match.
    /// Sentences must arrive in corpus order.
    pub fn observe(
        &mut self,
        sentence: u64,
        tokens: usize,
        matched_patterns: impl Iterator<Item = u64>,
    ) -> io::Result<()> {
        self.observe_counts(
            sentence,
            tokens,
            matched_patterns.map(|ordinal| (ordinal, 1)),
        )
    }

    pub(crate) fn observe_counts(
        &mut self,
        sentence: u64,
        tokens: usize,
        matched_patterns: impl Iterator<Item = (u64, usize)>,
    ) -> io::Result<()> {
        self.tally
            .observe_sentence(sentence, tokens, matched_patterns)
    }

    /// Merges spilled runs in first-occurrence order, skipping values without
    /// admitted sentences. Each record includes zeroes for unmatched patterns.
    pub fn into_records<'a>(
        self,
        published: &[u64],
        pattern_names: &'a [&'a str],
    ) -> io::Result<MetadataValueRecords<'a>> {
        let mut published = published.to_vec();
        published.sort_unstable();
        Ok(MetadataValueRecords {
            key: self.key,
            rows: self.tally.finish()?,
            published,
            pattern_names,
        })
    }
}

pub(crate) fn metadata_policy(max_pending_keys: usize, merge_fan_in: usize) -> SpillPolicy {
    SpillPolicy {
        max_pending_bytes: 8 << 20,
        max_pending_keys,
        merge_fan_in,
    }
}

pub struct MetadataValueRecords<'a> {
    key: String,
    rows: lingrep_corpus::MetadataRows,
    published: Vec<u64>,
    pattern_names: &'a [&'a str],
}

impl MetadataValueRecords<'_> {
    pub fn next_record(&mut self) -> io::Result<Option<MetadataValueData>> {
        let Some(row) = self.rows.next_record()? else {
            return Ok(None);
        };
        let mut hits = row.patterns.into_iter().peekable();
        let mut patterns = Vec::with_capacity(self.published.len());
        for &ordinal in &self.published {
            while hits.next_if(|hit| hit.ordinal < ordinal).is_some() {}
            let hit = hits.next_if(|hit| hit.ordinal == ordinal);
            patterns.push(PatternCount {
                pattern: (*self.pattern_names.get(ordinal as usize).ok_or_else(|| {
                    io::Error::other("published pattern ordinal is out of range")
                })?)
                .to_owned(),
                matches: hit.as_ref().map_or(0, |h| h.matches),
                sentences_matched: hit.map_or(0, |h| h.matching_units),
            });
        }
        Ok(Some(MetadataValueData {
            key: self.key.clone(),
            value: row.value,
            documents_admitted: row.admission.documents_admitted,
            sentences_admitted: row.admission.sentences_admitted,
            tokens_admitted: row.admission.tokens_admitted,
            patterns,
        }))
    }
}

#[cfg(test)]
#[test]
fn summary_vocabulary_limits_slots_and_long_strings_independently() {
    for (unique, width, frozen) in [(6, 1, false), (9, 1, true), (2, 300, true)] {
        let mut summary = SummaryAggregator::with_limits(4, 2, u64::MAX, 1).unwrap();
        for i in (0..unique).chain(0..unique) {
            summary
                .add(
                    SummaryPartition::pattern(0),
                    AggregationInput::Surface(format!("{i}{}", "x".repeat(width))),
                )
                .unwrap();
        }
        let mut rows = summary.finalize().unwrap();
        assert_eq!(
            rows.values.is_empty(),
            frozen,
            "unique={unique}, width={width}"
        );
        assert_eq!(
            rows.visit(None, |row| -> io::Result<()> {
                assert_eq!(row.count, 2);
                Ok(())
            })
            .unwrap(),
            unique
        );
    }
}

#[cfg(test)]
#[test]
fn spilled_summary_releases_vocabulary_before_publication() {
    let mut summary = SummaryAggregator::with_limits(4, 2, u64::MAX, 2).unwrap();
    for i in (0..40).chain(0..5) {
        summary
            .add(
                SummaryPartition::pattern(0),
                AggregationInput::Surface(format!("token-{i}")),
            )
            .unwrap();
    }
    let mut rows = summary.finalize_top(Some(2)).unwrap();
    assert!(rows.source().values.is_empty());
    let mut top = Vec::new();
    rows.visit(|row| -> io::Result<()> {
        top.push((row.group, row.count, row.rank));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        top,
        (0..2)
            .map(|i| (AggregationGroup::Surface(format!("token-{i}")), 2, i + 1))
            .collect::<Vec<_>>()
    );
}

#[cfg(test)]
#[test]
fn table_vocabulary_merges_resident_and_spilled_lexical_values_once() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("counts");
    let mut table = TableAggregation::new(
        u64::MAX,
        SpillLayout {
            shards: 3,
            merge_fan_in: 2,
        },
        &path,
    );
    let summary = table.counts_mut();
    summary.resident_key_limit = 3;
    for i in (0..45).rev() {
        let fields = [LexicalProjectedKeyField {
            name: "segments".into(),
            value: LexicalProjectedKeyValue::Segments(vec![
                String::new(),
                format!("term-{i:02}"),
                "共通".to_owned(),
            ]),
        }];
        for _ in 0..2 {
            summary
                .add(
                    SummaryPartition::sentence(0, i, i),
                    AggregationInput::LexicalKey(&fields),
                )
                .unwrap();
        }
    }
    let (mut groups, vocabulary) = table.finalize(&CancellationFlag::new()).unwrap();
    assert_eq!(vocabulary.rank("").unwrap(), 0);
    assert_eq!(vocabulary.rank("共通").unwrap(), 46);
    let mut events = 0;
    groups
        .visit(|event| -> io::Result<()> {
            let index = events / 2;
            match event {
                GroupEvent::Entry {
                    pattern_ordinal,
                    schema,
                    words,
                } => {
                    assert_eq!(events % 2, 0);
                    assert_eq!((pattern_ordinal, schema), (0, 4));
                    assert_eq!(words, [4, 0, index as u32 + 1, 46]);
                }
                GroupEvent::Sentence {
                    document_ordinal,
                    sentence_ordinal,
                    count,
                } => {
                    assert_eq!(events % 2, 1);
                    assert_eq!(
                        (document_ordinal, sentence_ordinal, count),
                        (index, index, 2)
                    );
                }
            }
            events += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(events, 90);
    drop(vocabulary);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[cfg(test)]
mod grouping_coverage_tests {
    use super::*;

    #[test]
    #[allow(clippy::panic_in_result_fn)]
    fn grouping_coverage_spills_with_bounded_keys_and_a_shared_temporary_budget() -> io::Result<()>
    {
        let run = |limit| -> io::Result<_> {
            let budget = Arc::new(TempBudget::new(16 * 1024 * 1024));
            let mut tally = GroupingTally {
                counts: SortedRunCounts::with_policy(
                    SpillPolicy {
                        max_pending_bytes: usize::MAX,
                        max_pending_keys: limit,
                        merge_fan_in: 2,
                    },
                    Arc::clone(&budget),
                )?,
                by_document: true,
            };
            for pattern in 0..3 {
                tally.counts.add((None, pattern, false), 0)?;
            }
            for document in 0..100 {
                for grouped in [false, true, true] {
                    tally.observe(SummaryPartition::document(0, document), grouped, 1)?;
                }
                if document % 2 == 0 {
                    tally.observe(SummaryPartition::document(1, document), true, 1)?;
                }
            }
            assert!(tally.counts.snapshot().peak_buffered_keys() <= limit);
            let mut rows = tally.into_records()?;
            let mut result = vec![rows.take_partition(None, &["first", "second", "absent"])?];
            for document in 0..100 {
                result.push(rows.take_partition(Some(document), &["first", "second", "absent"])?);
            }
            if limit == 2 {
                assert!(budget.peak_used_bytes() > 0);
            }
            assert!(budget.peak_used_bytes() <= budget.snapshot().limit_bytes());
            drop(rows);
            assert_eq!(budget.used_bytes(), 0);
            Ok(result)
        };
        let spilled = run(2)?;
        assert_eq!(spilled, run(65_536)?);
        assert_eq!(spilled[0][0].records_presented, 300);
        assert_eq!(spilled[0][0].records_grouped, 200);
        assert_eq!(spilled[0][0].records_unkeyed, 100);
        assert_eq!(spilled[0][1].records_presented, 50);
        assert_eq!(spilled[0][2].records_presented, 0);
        let budget = Arc::new(TempBudget::new(1));
        let mut tally = GroupingTally {
            counts: SortedRunCounts::with_policy(
                SpillPolicy {
                    max_pending_bytes: usize::MAX,
                    max_pending_keys: 2,
                    merge_fan_in: 2,
                },
                budget,
            )?,
            by_document: true,
        };
        let result = tally.observe(SummaryPartition::document(0, 0), true, 1);
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn summary_partition_ordering_matches_pattern_document_sentence_tuple() {
        let ordered = [
            SummaryPartition::pattern(0),
            SummaryPartition::document(0, 0),
            SummaryPartition::sentence(0, 0, 0),
            SummaryPartition::sentence(0, 0, 1),
            SummaryPartition::document(0, 1),
            SummaryPartition::sentence(0, 1, 0),
            SummaryPartition::pattern(1),
        ];
        for pair in ordered.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{:?} must precede {:?}",
                pair[0],
                pair[1]
            );
        }
    }
}
#[cfg(test)]
#[test]
fn group_identity_agrees_across_routing_interning_and_spill_order() {
    use LexicalProjectedKeyValue as Value;
    use OwnedAggregationInput as Group;

    let mut groups = vec![
        Group::Surface("犬".into()),
        Group::Term("犬".into()),
        Group::Unit("犬".into()),
    ];
    for names in [vec!["z"], vec!["a", "b"], vec!["a"], vec!["a", "a"]] {
        for value in ["犬", "", "犬a", "a", "猫"] {
            let ordinary = Group::Key(
                names
                    .iter()
                    .map(|name| ProjectedKeyField {
                        name: (*name).into(),
                        value: value.to_owned(),
                    })
                    .collect(),
            );
            let lexical = |cell: Value| {
                Group::LexicalKey(
                    names
                        .iter()
                        .map(|name| LexicalProjectedKeyField {
                            name: (*name).into(),
                            value: cell.clone(),
                        })
                        .collect(),
                )
            };
            let scalar = lexical(Value::Scalar(value.into()));
            let segments = lexical(Value::Segments(vec![value.into()]));
            assert_eq!(ordinary, scalar);
            assert!(ordinary < segments);
            groups.extend([
                ordinary,
                scalar,
                segments,
                lexical(Value::Segments(Vec::new())),
            ]);
        }
    }
    let partition = SummaryPartition::pattern(3);
    let keys: Vec<_> = groups
        .iter()
        .cloned()
        .map(|group| AggregationKey::new(partition, group))
        .collect();
    let mut collision = AggregationKey::new(partition, Group::Surface("different".into()));
    collision.hash = keys[0].hash;
    assert_ne!(collision, keys[0]);
    let mut store = GroupStore::default();
    let ids = groups
        .iter()
        .map(|g| store.store(3, g.as_input()))
        .collect::<io::Result<Vec<_>>>()
        .unwrap();
    let snapshot = store.into_snapshot();
    fn ranks<T: Ord>(entries: &[T]) -> Vec<u32> {
        entries
            .iter()
            .map(|x| entries.iter().filter(|y| *y < x).count() as u32)
            .collect()
    }
    let schemas = ranks(&snapshot.key_schemas);
    let values = ranks(&snapshot.values);
    let ranked = ids
        .iter()
        .cloned()
        .map(|g| g.canonicalize(&schemas, &values))
        .collect::<io::Result<Vec<_>>>()
        .unwrap();
    for (i, left) in groups.iter().enumerate() {
        assert_eq!(
            left,
            &resolve_group(ids[i].clone(), &snapshot.key_schemas, &snapshot.values).unwrap()
        );
        for (j, right) in groups.iter().enumerate() {
            assert_eq!(left.cmp(right), ranked[i].cmp(&ranked[j]));
            assert_eq!(left == right, ids[i] == ids[j]);
            assert_eq!(left == right, keys[i] == keys[j]);
        }
    }
}
#[cfg(test)]
#[test]
fn pruned_and_complete_summaries_agree_on_partition_ranks() {
    for limit in [1, 4, 128] {
        for top in [None, Some(0), Some(1), Some(3), Some(9)] {
            let collect = |prune: bool| {
                let mut counts = SummaryAggregator::with_limits(limit, 2, u64::MAX, 3).unwrap();
                for i in 0..51 {
                    counts
                        .add(
                            SummaryPartition::pattern(i % 2),
                            AggregationInput::Surface(format!("word-{}", i % 7)),
                        )
                        .unwrap();
                }
                let mut rows = Vec::new();
                let mut push = |row| -> io::Result<()> {
                    rows.push(row);
                    Ok(())
                };
                if prune {
                    counts.finalize_top(top).unwrap().visit(&mut push).unwrap();
                } else {
                    counts.finalize().unwrap().visit(top, &mut push).unwrap();
                }
                rows
            };
            assert_eq!(collect(true), collect(false), "limit={limit} top={top:?}");
        }
    }
}

#[cfg(test)]
#[test]
fn group_order_preserves_vocabulary_and_releases_runs_on_cancellation() {
    for limit in [2, 100] {
        for cancel in [false, true] {
            let mut summary = SummaryAggregator::with_limits(limit, 2, u64::MAX, 3).unwrap();
            let budget = summary.temp_budget();
            for i in (0..32).rev() {
                summary
                    .add(
                        SummaryPartition::sentence(0, i / 2, i),
                        AggregationInput::Surface(format!("{:02}", i % 8)),
                    )
                    .unwrap();
            }
            let flag = CancellationFlag::new();
            if cancel {
                flag.cancel();
                assert!(
                    matches!(summary.finalize_by_group(&flag), Err(e) if e.kind()==io::ErrorKind::Interrupted)
                );
            } else {
                let mut groups = summary.finalize_by_group(&flag).unwrap();
                let expected: Vec<Box<str>> = (0..8).map(|i| format!("{i:02}").into()).collect();
                assert_eq!(groups.values(), expected);
                let mut rank = 0;
                let mut seen = Vec::new();
                groups
                    .visit(|event| -> io::Result<()> {
                        match event {
                            GroupEvent::Entry { words, .. } => rank = words[0],
                            GroupEvent::Sentence {
                                document_ordinal,
                                sentence_ordinal,
                                count,
                            } => seen.push((rank, document_ordinal, sentence_ordinal, count)),
                        }
                        Ok(())
                    })
                    .unwrap();
                let mut expected: Vec<_> = (0..32).map(|i| ((i % 8) as u32, i / 2, i, 1)).collect();
                expected.sort_unstable();
                assert_eq!(seen, expected);
            }
            assert_eq!(budget.used_bytes(), 0);
        }
    }
}
