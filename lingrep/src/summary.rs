//! Exact bounded aggregation for `(authored pattern, document, typed group)` keys,
//! and for per-pattern counts under each section label or document metadata value.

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

fn resident_keys() -> usize {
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

/// Count-table entries refer to a shared vocabulary sorted by value.
type ValueId = u32;

#[derive(Default)]
struct ValueInterner {
    values: IndexSet<Box<str>, BuildHasherDefault<rustc_hash::FxHasher>>,
}

impl ValueInterner {
    /// Borrows, so a repeat sighting — overwhelmingly the common case — costs
    /// a hash and a probe and nothing else, and only a first sighting
    /// allocates. This is why [`AggregationInput`] hands over the record's own
    /// fields rather than a clone of them.
    fn intern(&mut self, value: &str) -> io::Result<ValueId> {
        let index = match self.values.get_index_of(value) {
            Some(index) => index,
            None => self.values.insert_full(Box::from(value)).0,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SummaryOrder {
    partition: SummaryPartition,
    count: usize,
    group: StoredGroup,
}

/// Sentence partitions feed the count-table writer and need vocabulary IDs.
/// Other partitions carry their text through spill so that draining a run
/// releases its strings even when every key in the corpus is unique.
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
/// `Scalar` precedes `Segments`, which is both the derived order of the value
/// this mirrors and what [`cmp_mixed_key`] assumes of an ordinary key value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum StoredLexicalValue {
    Scalar(ValueId),
    Segments(Vec<ValueId>),
}

impl PartialEq for StoredGroup {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for StoredGroup {}

impl PartialOrd for StoredGroup {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for StoredGroup {
    fn cmp(&self, other: &Self) -> Ordering {
        fn rank(group: &StoredGroup) -> u8 {
            match group {
                StoredGroup::Text(_) => 4,
                StoredGroup::Surface(_) => 0,
                StoredGroup::Unit(_) => 1,
                StoredGroup::Term(_) => 2,
                StoredGroup::Key { .. } | StoredGroup::LexicalKey { .. } => 3,
            }
        }
        rank(self)
            .cmp(&rank(other))
            .then_with(|| match (self, other) {
                (Self::Text(a), Self::Text(b)) => a.cmp(b),
                (Self::Surface(a), Self::Surface(b))
                | (Self::Unit(a), Self::Unit(b))
                | (Self::Term(a), Self::Term(b)) => a.cmp(b),
                (
                    Self::Key {
                        schema: a_schema,
                        values: a,
                    },
                    Self::Key {
                        schema: b_schema,
                        values: b,
                    },
                ) => a_schema.cmp(b_schema).then_with(|| a.cmp(b)),
                (
                    Self::LexicalKey {
                        schema: a_schema,
                        values: a,
                    },
                    Self::LexicalKey {
                        schema: b_schema,
                        values: b,
                    },
                ) => a_schema.cmp(b_schema).then_with(|| a.cmp(b)),
                (
                    Self::Key {
                        schema: a_schema,
                        values: a,
                    },
                    Self::LexicalKey {
                        schema: b_schema,
                        values: b,
                    },
                ) => a_schema.cmp(b_schema).then_with(|| cmp_mixed_key(a, b)),
                (
                    Self::LexicalKey {
                        schema: a_schema,
                        values: a,
                    },
                    Self::Key {
                        schema: b_schema,
                        values: b,
                    },
                ) => a_schema
                    .cmp(b_schema)
                    .then_with(|| cmp_mixed_key(b, a).reverse()),
                _ => Ordering::Equal,
            })
    }
}

fn cmp_mixed_key(ordinary: &[ValueId], lexical: &[StoredLexicalValue]) -> Ordering {
    for (left, right) in ordinary.iter().zip(lexical) {
        let order = match right {
            StoredLexicalValue::Scalar(right) => left.cmp(right),
            StoredLexicalValue::Segments(_) => Ordering::Less,
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    ordinary.len().cmp(&lexical.len())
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
/// Its equality — hand-written below — must therefore mean exactly what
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

    fn variant_rank(&self) -> u8 {
        match self {
            Self::Surface(_) => 0,
            Self::Unit(_) => 1,
            Self::Term(_) => 2,
            Self::Key(_) | Self::LexicalKey(_) => 3,
        }
    }
}

/// String-level counterpart of [`cmp_mixed_key`]: an ordinary value compares
/// to a lexical scalar as the strings compare, and precedes any segments list.
fn cmp_owned_mixed(
    ordinary: &[ProjectedKeyField],
    lexical: &[LexicalProjectedKeyField],
) -> Ordering {
    for (left, right) in ordinary.iter().zip(lexical) {
        let order = match &right.value {
            LexicalProjectedKeyValue::Scalar(value) => left.value.as_str().cmp(value.as_str()),
            LexicalProjectedKeyValue::Segments(_) => Ordering::Less,
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    ordinary.len().cmp(&lexical.len())
}

fn cmp_names<'a>(a: impl Iterator<Item = &'a str>, b: impl Iterator<Item = &'a str>) -> Ordering {
    a.cmp(b)
}

impl PartialEq for OwnedAggregationInput {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for OwnedAggregationInput {}

impl PartialOrd for OwnedAggregationInput {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OwnedAggregationInput {
    fn cmp(&self, other: &Self) -> Ordering {
        self.variant_rank()
            .cmp(&other.variant_rank())
            .then_with(|| match (self, other) {
                (Self::Surface(a), Self::Surface(b)) | (Self::Unit(a), Self::Unit(b)) => a.cmp(b),
                (Self::Term(a), Self::Term(b)) => a.cmp(b),
                (Self::Key(a), Self::Key(b)) => cmp_names(
                    a.iter().map(|field| field.name.as_str()),
                    b.iter().map(|field| field.name.as_str()),
                )
                .then_with(|| {
                    a.iter()
                        .map(|field| field.value.as_str())
                        .cmp(b.iter().map(|field| field.value.as_str()))
                }),
                (Self::LexicalKey(a), Self::LexicalKey(b)) => cmp_names(
                    a.iter().map(|field| field.name.as_str()),
                    b.iter().map(|field| field.name.as_str()),
                )
                .then_with(|| {
                    a.iter()
                        .map(|field| &field.value)
                        .cmp(b.iter().map(|field| &field.value))
                }),
                (Self::Key(a), Self::LexicalKey(b)) => cmp_names(
                    a.iter().map(|field| field.name.as_str()),
                    b.iter().map(|field| field.name.as_str()),
                )
                .then_with(|| cmp_owned_mixed(a, b)),
                (Self::LexicalKey(a), Self::Key(b)) => cmp_names(
                    a.iter().map(|field| field.name.as_str()),
                    b.iter().map(|field| field.name.as_str()),
                )
                .then_with(|| cmp_owned_mixed(b, a).reverse()),
                _ => Ordering::Equal,
            })
    }
}

/// The routing hash of a group, over its strings.
///
/// Written by hand for the same reason [`OwnedAggregationInput`]'s equality
/// is: equal groups must land on one shard, so a lexical scalar hashes
/// exactly as an ordinary key value does and both key variants share a tag.
/// Field names stand in for the interned schema id — equality of names is
/// equality of schema. The hash never leaves the process.
pub(crate) fn shard_hash(partition: SummaryPartition, group: &OwnedAggregationInput) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    partition.hash(&mut hasher);
    fn hash_key_parts<'a>(
        hasher: &mut rustc_hash::FxHasher,
        names: impl Iterator<Item = &'a str>,
        values: impl Iterator<Item = &'a LexicalProjectedKeyValue>,
    ) {
        3_u8.hash(hasher);
        for name in names {
            name.hash(hasher);
        }
        for value in values {
            match value {
                LexicalProjectedKeyValue::Scalar(value) => {
                    0_u8.hash(hasher);
                    value.hash(hasher);
                }
                LexicalProjectedKeyValue::Segments(segments) => {
                    1_u8.hash(hasher);
                    segments.hash(hasher);
                }
            }
        }
    }
    match group {
        OwnedAggregationInput::Surface(value) => {
            0_u8.hash(&mut hasher);
            value.hash(&mut hasher);
        }
        OwnedAggregationInput::Unit(value) => {
            1_u8.hash(&mut hasher);
            value.hash(&mut hasher);
        }
        OwnedAggregationInput::Term(value) => {
            2_u8.hash(&mut hasher);
            value.as_str().hash(&mut hasher);
        }
        OwnedAggregationInput::Key(fields) => {
            3_u8.hash(&mut hasher);
            for field in fields {
                field.name.as_str().hash(&mut hasher);
            }
            for field in fields {
                0_u8.hash(&mut hasher);
                field.value.hash(&mut hasher);
            }
        }
        OwnedAggregationInput::LexicalKey(fields) => hash_key_parts(
            &mut hasher,
            fields.iter().map(|field| field.name.as_str()),
            fields.iter().map(|field| &field.value),
        ),
    }
    hasher.finish()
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

impl PartialEq for SummaryOrder {
    fn eq(&self, other: &Self) -> bool {
        self.partition == other.partition && self.count == other.count && self.group == other.group
    }
}

impl Eq for SummaryOrder {}

impl PartialOrd for SummaryOrder {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SummaryOrder {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OrderBy {
    Count(Option<u64>),
    Group,
}

enum OrderedShard {
    Count(SortedRunCounts<SummaryOrder>),
    Group(SortedRunCounts<GroupOrder>),
}

/// What the scan sends a counting shard.
enum ShardRequest {
    /// Groups to count with the tally each already carries: one for a scanned
    /// record, more for an entry migrated from the inline buffer. Groups
    /// arrive as strings. Count-table shards intern them locally.
    Batch(Vec<(SummaryPartition, OwnedAggregationInput, usize)>),
    /// The end of the scan's additions: the shard answers on its dedicated
    /// snapshot channel with its local identity domain — vocabulary and key
    /// schemas — so the scan can compute the canonical global ranks the
    /// following [`ShardRequest::Order`] carries. The answer channel's sender
    /// lives on the shard thread itself, never inside a queued message, so a
    /// shard that dies with this request still buffered disconnects the
    /// waiting scan instead of deadlocking it.
    Snapshot,
    /// The canonical identities to order by, indexed by this shard's local
    /// ids. The shard answers by returning its ordered half and exiting.
    Order {
        schema_remap: Arc<Vec<u32>>,
        value_ranks: Arc<Vec<ValueId>>,
        by: OrderBy,
        cancellation: Option<CancellationFlag>,
    },
}

/// One shard's identity domain, surrendered at the snapshot handshake.
///
/// `values[id]` is the string local `ValueId` `id` interned; `key_schemas[id]`
/// likewise for local schema ids. Local ids are schedule-dependent and never
/// observable: finalize rewrites both into canonical global identities before
/// anything is ordered or published.
struct ShardSnapshot {
    values: Vec<Box<str>>,
    key_schemas: Vec<Vec<CompactString>>,
}

struct Shard {
    sender: Option<Sender<ShardRequest>>,
    /// The thread's answer to [`ShardRequest::Snapshot`]. Its sender is owned
    /// by the shard thread's stack, so thread exit — orderly or on error —
    /// disconnects this receiver rather than leaving a reply sender alive in
    /// an undrained request queue.
    snapshots: Receiver<ShardSnapshot>,
    thread: Option<JoinHandle<io::Result<OrderedShard>>>,
    /// Groups awaiting dispatch to this shard's thread.
    batch: Vec<(SummaryPartition, OwnedAggregationInput, usize)>,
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
    if sender.send(ShardRequest::Batch(batch)).is_err() {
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
    /// Flushes every pending batch and collects each shard's identity domain.
    ///
    /// After this returns, no further additions are legal: the snapshot is
    /// the moment a shard's local ids stop growing, which is what makes the
    /// rank tables finalize computes from it complete.
    fn snapshot(&mut self) -> io::Result<Vec<ShardSnapshot>> {
        for shard in &mut self.shards {
            if !shard.batch.is_empty() {
                dispatch_shard(shard)?;
            }
            let Some(sender) = shard.sender.as_ref() else {
                return Err(io::Error::other("summary shard closed before its snapshot"));
            };
            if sender.send(ShardRequest::Snapshot).is_err() {
                return Err(join_shard_error(shard));
            }
        }
        let mut snapshots = Vec::with_capacity(self.shards.len());
        for shard in &mut self.shards {
            match shard.snapshots.recv() {
                Ok(snapshot) => snapshots.push(snapshot),
                Err(_) => return Err(join_shard_error(shard)),
            }
        }
        Ok(snapshots)
    }

    /// Hands each shard its ordering identities and collects the ordered
    /// halves. Every thread is joined before this returns, error or not.
    fn shutdown(
        &mut self,
        orders: Vec<(Arc<Vec<u32>>, Arc<Vec<ValueId>>)>,
        by: OrderBy,
        cancellation: Option<&CancellationFlag>,
    ) -> io::Result<Vec<OrderedShard>> {
        for (shard, (schema_remap, value_ranks)) in self.shards.iter_mut().zip(orders) {
            let Some(sender) = shard.sender.take() else {
                continue;
            };
            let _ = sender.send(ShardRequest::Order {
                schema_remap,
                value_ranks,
                by,
                cancellation: cancellation.cloned(),
            });
        }
        // Every sender is gone, so every shard's loop has an end and joining
        // cannot hang.
        let mut ordered = Vec::with_capacity(self.shards.len());
        let mut first_error = None;
        for shard in &mut self.shards {
            let Some(thread) = shard.thread.take() else {
                continue;
            };
            match thread.join() {
                Ok(Ok(counts)) => ordered.push(counts),
                Ok(Err(error)) => {
                    first_error.get_or_insert(error);
                }
                Err(_) => {
                    first_error.get_or_insert(io::Error::other("summary shard panicked"));
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(ordered),
        }
    }
}

/// One counting shard: phase-1 exact counts over its partition of the key
/// space during the scan, then its own phase-2 ordering sort once the scan
/// closes with the canonical identities.
/// The identity state one shard interns its groups against.
///
/// The aggregation front end, off the scan thread: value interning,
/// key-schema registration, and the per-pattern schema candidates. Each
/// shard owns one, so its ids are local to the shard and schedule-dependent —
/// which is fine, because the snapshot handshake maps
/// them all into one canonical global domain before anything is ordered.
#[derive(Default)]
struct GroupStore {
    values: ValueInterner,
    key_schemas: Vec<Vec<CompactString>>,
    pattern_schemas: BTreeMap<u64, Vec<u32>>,
}

impl GroupStore {
    fn store(
        &mut self,
        pattern_ordinal: u64,
        group: AggregationInput<'_>,
    ) -> io::Result<StoredGroup> {
        match group {
            AggregationInput::Surface(value) => {
                Ok(StoredGroup::Surface(self.values.intern(&value)?))
            }
            AggregationInput::Unit(value) => Ok(StoredGroup::Unit(self.values.intern(value)?)),
            AggregationInput::Term(value) => Ok(StoredGroup::Term(self.values.intern(value)?)),
            AggregationInput::Key(fields) => {
                let candidates = self.pattern_schemas.entry(pattern_ordinal).or_default();
                let existing = candidates.iter().copied().find(|schema| {
                    self.key_schemas[*schema as usize]
                        .iter()
                        .map(CompactString::as_str)
                        .eq(fields.iter().map(|field| field.name.as_str()))
                });
                let schema = if let Some(schema) = existing {
                    schema
                } else {
                    let schema = u32::try_from(self.key_schemas.len())
                        .map_err(|_| io::Error::other("summary key schema count exceeds u32"))?;
                    self.key_schemas
                        .push(fields.iter().map(|field| field.name.clone()).collect());
                    candidates.push(schema);
                    schema
                };
                let mut values = Vec::with_capacity(fields.len());
                for field in fields {
                    values.push(self.values.intern(&field.value)?);
                }
                Ok(StoredGroup::Key { schema, values })
            }
            AggregationInput::LexicalKey(fields) => {
                let candidates = self.pattern_schemas.entry(pattern_ordinal).or_default();
                let names = fields
                    .iter()
                    .map(|field| field.name.clone())
                    .collect::<Vec<_>>();
                let existing = candidates
                    .iter()
                    .copied()
                    .find(|schema| self.key_schemas[*schema as usize] == names);
                let schema = if let Some(schema) = existing {
                    schema
                } else {
                    let schema = u32::try_from(self.key_schemas.len())
                        .map_err(|_| io::Error::other("summary key schema count exceeds u32"))?;
                    self.key_schemas.push(names);
                    candidates.push(schema);
                    schema
                };
                let mut values = Vec::with_capacity(fields.len());
                for field in fields {
                    values.push(match &field.value {
                        LexicalProjectedKeyValue::Scalar(value) => {
                            StoredLexicalValue::Scalar(self.values.intern(value)?)
                        }
                        LexicalProjectedKeyValue::Segments(segments) => {
                            let mut interned = Vec::with_capacity(segments.len());
                            for segment in segments {
                                interned.push(self.values.intern(segment)?);
                            }
                            StoredLexicalValue::Segments(interned)
                        }
                    });
                }
                Ok(StoredGroup::LexicalKey { schema, values })
            }
        }
    }

    fn into_snapshot(self) -> ShardSnapshot {
        ShardSnapshot {
            values: self.values.values.into_iter().collect(),
            key_schemas: self.key_schemas,
        }
    }
}

fn shard_thread(
    receiver: Receiver<ShardRequest>,
    snapshots: Sender<ShardSnapshot>,
    resident_key_limit: usize,
    merge_fan_in: usize,
    budget: Arc<TempBudget>,
) -> io::Result<OrderedShard> {
    let mut counts = SortedRunCounts::<SummaryKey>::with_policy(
        SpillPolicy {
            max_pending_bytes: usize::MAX,
            max_pending_keys: resident_key_limit,
            merge_fan_in,
        },
        Arc::clone(&budget),
    )?;
    let mut store = GroupStore::default();
    for request in &receiver {
        match request {
            ShardRequest::Batch(batch) => {
                for (partition, group, count) in batch {
                    let group = if partition.sentence_ordinal().is_some() {
                        store.store(partition.pattern_ordinal, group.as_input())?
                    } else {
                        StoredGroup::Text(group)
                    };
                    counts.add(SummaryKey { partition, group }, count)?;
                }
            }
            ShardRequest::Snapshot => {
                // Every batch precedes the snapshot, so the local id domain
                // is complete here and surrendering it closes it.
                let snapshot = std::mem::take(&mut store).into_snapshot();
                if snapshots.send(snapshot).is_err() {
                    return Err(io::Error::other(
                        "summary scan dropped its snapshot receiver",
                    ));
                }
            }
            ShardRequest::Order {
                schema_remap,
                value_ranks,
                by,
                cancellation,
            } => {
                if let Some(cancellation) = &cancellation {
                    counts.set_cancellation(cancellation.clone());
                }
                // Drain rather than finalize-and-visit: the drain flushes and
                // merges only if something spilled, and it releases each
                // counted entry as the ordered buffer grows, so the phase
                // transition holds one buffer's worth of tallies, not two.
                let mut drain = counts.into_sorted_drain()?;
                return match by {
                    OrderBy::Count(top) => {
                        let mut ordered = SortedRunCounts::with_policy(
                            SpillPolicy {
                                max_pending_bytes: usize::MAX,
                                max_pending_keys: resident_key_limit,
                                merge_fan_in,
                            },
                            Arc::clone(&budget),
                        )?;
                        // Each key belongs to one shard. A key below its shard's
                        // top K cannot reach the global top K of the partition.
                        let limit = top
                            .and_then(|k| usize::try_from(k).ok())
                            .filter(|&k| k <= resident_key_limit);
                        let mut best = std::collections::BinaryHeap::<SummaryOrder>::new();
                        while let Some((key, count)) = drain.next_entry()? {
                            let entry = SummaryOrder {
                                partition: key.partition,
                                count,
                                group: key.group.canonicalize(&schema_remap, &value_ranks)?,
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
                        ordered.finalize()?;
                        Ok(OrderedShard::Count(ordered))
                    }
                    OrderBy::Group => {
                        let mut ordered = SortedRunCounts::with_policy(
                            SpillPolicy {
                                max_pending_bytes: usize::MAX,
                                max_pending_keys: resident_key_limit,
                                merge_fan_in,
                            },
                            Arc::clone(&budget),
                        )?;
                        if let Some(cancellation) = &cancellation {
                            ordered.set_cancellation(cancellation.clone());
                        }
                        while let Some((key, count)) = drain.next_entry()? {
                            if cancellation
                                .as_ref()
                                .is_some_and(CancellationFlag::is_cancelled)
                            {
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
                                    group: key.group.canonicalize(&schema_remap, &value_ranks)?,
                                    document_ordinal,
                                    sentence_ordinal,
                                },
                                count,
                            )?;
                        }
                        ordered.finalize()?;
                        Ok(OrderedShard::Group(ordered))
                    }
                };
            }
        }
    }
    // The scan dropped its sender without closing with `Order`: the run was
    // abandoned, so there is nothing to return and nobody to read it.
    Err(io::Error::other("summary scan ended without ordering"))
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
    Inline(IndexMap<InlineKey, usize, FxBuildHasher>),
    Sharded(ShardPool),
}

/// An inline tally key that hashes as its routing hash.
struct InlineKey {
    hash: u64,
    partition: SummaryPartition,
    group: OwnedAggregationInput,
}

impl PartialEq for InlineKey {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash
            && self.partition.cmp(&other.partition) == Ordering::Equal
            && self.group == other.group
    }
}
impl Eq for InlineKey {}

impl Hash for InlineKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

/// Scan-phase exact counts, sharded by group hash across a small pool of
/// counting threads once the workload spills. No caller-visible row is
/// available until [`SummaryAggregator::finalize`] completes both external
/// phases.
///
/// Each group lives on exactly one shard. Only count tables need to reconcile
/// local value IDs before the final merge.
pub struct SummaryAggregator {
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

    pub(crate) fn for_count_table(
        max_temp_bytes: u64,
        layout: SpillLayout,
        destination: &Path,
    ) -> Self {
        let directory = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let budget = TempBudget::new(max_temp_bytes).with_spill_directory(directory.to_owned());
        Self::from_budget(resident_keys(), layout.merge_fan_in, layout.shards, budget)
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
            resident_key_limit,
            merge_fan_in,
            shard_count: shards.max(1),
            budget,
        }
    }

    /// Spawns the shard pool and migrates the inline tallies to it by key
    /// hash. Called at the moment the inline buffer fills, and by `finalize`
    /// so both external phases always run in the shards.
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
        for _ in 0..self.shard_count {
            let (sender, receiver) = crossbeam_channel::bounded(SHARD_QUEUE_BATCHES);
            let (snapshot_sender, snapshots) = crossbeam_channel::bounded(1);
            let shard_budget = Arc::clone(&self.budget);
            let thread = std::thread::Builder::new()
                .name("summary-shard".into())
                .spawn(move || {
                    shard_thread(
                        receiver,
                        snapshot_sender,
                        per_shard_limit,
                        merge_fan_in,
                        shard_budget,
                    )
                })?;
            pool.shards.push(Shard {
                sender: Some(sender),
                snapshots,
                thread: Some(thread),
                batch: Vec::with_capacity(AGGREGATION_BATCH_KEYS),
            });
        }
        for (
            InlineKey {
                hash,
                partition,
                group,
            },
            count,
        ) in tallies
        {
            let index = (hash % pool.shards.len() as u64) as usize;
            let shard = &mut pool.shards[index];
            shard.batch.push((partition, group, count));
            if shard.batch.len() >= AGGREGATION_BATCH_KEYS {
                dispatch_shard(shard)?;
            }
        }
        self.mode = ScanMode::Sharded(pool);
        Ok(())
    }

    pub fn add(
        &mut self,
        partition: SummaryPartition,
        group: AggregationInput<'_>,
    ) -> io::Result<()> {
        self.add_group(partition, group.into_owned(), None, 1)
    }

    /// Adds `count` occurrences. Pass the [`shard_hash`] of this partition and group.
    pub(crate) fn add_owned_prehashed(
        &mut self,
        partition: SummaryPartition,
        group: OwnedAggregationInput,
        hash: u64,
        count: usize,
    ) -> io::Result<()> {
        self.add_group(partition, group, Some(hash), count)
    }

    pub fn temp_budget(&self) -> Arc<TempBudget> {
        Arc::clone(&self.budget)
    }

    pub(crate) fn add_group(
        &mut self,
        partition: SummaryPartition,
        group: OwnedAggregationInput,
        hash: Option<u64>,
        added: usize,
    ) -> io::Result<()> {
        match &mut self.mode {
            ScanMode::Inline(tallies) => {
                let hash = hash.unwrap_or_else(|| shard_hash(partition, &group));
                let count = tallies
                    .entry(InlineKey {
                        hash,
                        partition,
                        group,
                    })
                    .or_insert(0);
                *count = count
                    .checked_add(added)
                    .ok_or_else(|| io::Error::other("summary count overflow"))?;
                if tallies.len() >= self.resident_key_limit {
                    self.engage_shards()?;
                }
            }
            ScanMode::Sharded(pool) => {
                let hash = hash.unwrap_or_else(|| shard_hash(partition, &group));
                let index = (hash % pool.shards.len() as u64) as usize;
                let shard = &mut pool.shards[index];
                shard.batch.push((partition, group, added));
                if shard.batch.len() >= AGGREGATION_BATCH_KEYS {
                    dispatch_shard(shard)?;
                }
            }
        }
        Ok(())
    }

    pub fn finalize(self) -> io::Result<FinalizedSummary> {
        self.finalize_top(None)
    }

    pub(crate) fn finalize_top(self, top: Option<u64>) -> io::Result<FinalizedSummary> {
        let (shards, budget, key_schemas, values) = self.finalize_by(OrderBy::Count(top), None)?;
        let shards = shards
            .into_iter()
            .map(|shard| match shard {
                OrderedShard::Count(counts) => Ok(counts),
                OrderedShard::Group(_) => Err(io::Error::other("shard ordered by group")),
            })
            .collect::<io::Result<_>>()?;
        Ok(FinalizedSummary {
            shards,
            budget,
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
        let (shards, budget, key_schemas, values) =
            self.finalize_by(OrderBy::Group, Some(cancellation))?;
        let shards = shards
            .into_iter()
            .map(|shard| match shard {
                OrderedShard::Group(counts) => Ok(counts),
                OrderedShard::Count(_) => Err(io::Error::other("shard ordered by count")),
            })
            .collect::<io::Result<_>>()?;
        Ok(FinalizedGroups {
            shards,
            budget,
            key_schemas,
            values,
        })
    }

    #[allow(clippy::type_complexity)]
    fn finalize_by(
        mut self,
        by: OrderBy,
        cancellation: Option<&CancellationFlag>,
    ) -> io::Result<(
        Vec<OrderedShard>,
        Arc<TempBudget>,
        Vec<Vec<CompactString>>,
        Vec<Box<str>>,
    )> {
        // A run that never filled the inline buffer runs both external phases
        // in the shards it now spawns; migrating at most a buffer's worth of
        // tallies is cheaper than keeping a second, inline ordering path.
        self.engage_shards()?;
        let ScanMode::Sharded(pool) = &mut self.mode else {
            return Err(io::Error::other("summary scan failed to engage its shards"));
        };
        // The snapshot closes every shard's local id domain; the union of
        // those domains is the canonical one. Value rank is lexicographic, so
        // comparing two ranks answers exactly what comparing the two strings
        // would, wherever the values were first interned.
        let snapshots = pool.snapshot()?;
        let mut values: Vec<Box<str>> = snapshots
            .iter()
            .flat_map(|snapshot| snapshot.values.iter().cloned())
            .collect();
        values.sort_unstable();
        values.dedup();
        if u32::try_from(values.len()).is_err() {
            return Err(value_count_overflow());
        }
        let mut key_schemas: Vec<Vec<CompactString>> = snapshots
            .iter()
            .flat_map(|snapshot| snapshot.key_schemas.iter().cloned())
            .collect();
        key_schemas.sort_unstable();
        key_schemas.dedup();
        let mut orders = Vec::with_capacity(snapshots.len());
        for snapshot in &snapshots {
            let value_ranks = snapshot
                .values
                .iter()
                .map(|value| {
                    values
                        .binary_search(value)
                        .map_err(|_| {
                            io::Error::other("summary value is absent from the canonical table")
                        })
                        .and_then(|rank| {
                            ValueId::try_from(rank).map_err(|_| value_count_overflow())
                        })
                })
                .collect::<io::Result<Vec<_>>>()?;
            let schema_remap = snapshot
                .key_schemas
                .iter()
                .map(|schema| {
                    key_schemas
                        .binary_search(schema)
                        .map_err(|_| {
                            io::Error::other(
                                "summary key schema is absent from the canonical table",
                            )
                        })
                        .and_then(|index| {
                            u32::try_from(index).map_err(|_| {
                                io::Error::other("canonical summary key schema count exceeds u32")
                            })
                        })
                })
                .collect::<io::Result<Vec<_>>>()?;
            orders.push((Arc::new(schema_remap), Arc::new(value_ranks)));
        }
        let shards = pool.shutdown(orders, by, cancellation)?;
        Ok((shards, Arc::clone(&self.budget), key_schemas, values))
    }
}

/// Fully scanned, merged, and ordered exact summary ready for publication.
pub struct FinalizedSummary {
    /// Each shard's ordered half. The partition is disjoint by key and every
    /// stream is sorted by [`SummaryOrder`]'s own order, so the published
    /// order is their plain merge.
    shards: Vec<SortedRunCounts<SummaryOrder>>,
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
        let mut drains = Vec::with_capacity(self.shards.len());
        for counts in self.shards.drain(..) {
            drains.push(counts.into_sorted_drain()?);
        }
        let mut heads = Vec::with_capacity(drains.len());
        for drain in &mut drains {
            heads.push(drain.next_entry()?.map(|(entry, _count)| entry));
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
            heads[next] = drains[next].next_entry()?.map(|(entry, _count)| entry);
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
                group: materialize_group(entry.group, &self.key_schemas, &self.values)?,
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

fn materialize_group(
    group: StoredGroup,
    key_schemas: &[Vec<CompactString>],
    interned: &[Box<str>],
) -> io::Result<AggregationGroup> {
    match group {
        StoredGroup::Text(text) => Ok(match text {
            OwnedAggregationInput::Surface(value) => AggregationGroup::Surface(value),
            OwnedAggregationInput::Unit(value) => AggregationGroup::Unit(value),
            OwnedAggregationInput::Term(value) => AggregationGroup::Term(value.into_string()),
            OwnedAggregationInput::Key(fields) => AggregationGroup::Key(fields),
            OwnedAggregationInput::LexicalKey(fields) => AggregationGroup::LexicalKey(fields),
        }),
        StoredGroup::Surface(value) => {
            Ok(AggregationGroup::Surface(resolve_value(value, interned)?))
        }
        StoredGroup::Unit(value) => Ok(AggregationGroup::Unit(resolve_value(value, interned)?)),
        StoredGroup::Term(value) => Ok(AggregationGroup::Term(resolve_value(value, interned)?)),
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
            Ok(AggregationGroup::Key(fields))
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
            Ok(AggregationGroup::LexicalKey(fields))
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
    shards: Vec<SortedRunCounts<GroupOrder>>,
    budget: Arc<TempBudget>,
    key_schemas: Vec<Vec<CompactString>>,
    values: Vec<Box<str>>,
}

impl FinalizedGroups {
    pub fn peak_temp_bytes(&self) -> u64 {
        self.budget.peak_used_bytes()
    }

    /// The vocabulary key words index, in lexicographic order.
    pub fn values(&self) -> &[Box<str>] {
        &self.values
    }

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
    documents: u64,
    sentences: u64,
    tokens: u64,
}

struct SlotTally {
    totals: Vec<SlotTotals>,
    last_document: Vec<Option<u64>>,
    counts: SortedRunCounts<SlotCountKey>,
    matched: Vec<u64>,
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
            last_document: vec![None; slots],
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
        document: u64,
        tokens: usize,
        matched_patterns: impl Iterator<Item = u64>,
    ) -> io::Result<()> {
        let overflow = || io::Error::other("per-slot count overflow");
        self.matched.clear();
        self.matched.extend(matched_patterns);
        self.matched.sort_unstable();
        let tokens = tokens as u64;
        for &slot in slots {
            let totals = &mut self.totals[slot as usize];
            let last_document = &mut self.last_document[slot as usize];
            if *last_document != Some(document) {
                *last_document = Some(document);
                totals.documents = totals.documents.checked_add(1).ok_or_else(overflow)?;
            }
            totals.sentences = totals.sentences.checked_add(1).ok_or_else(overflow)?;
            totals.tokens = totals.tokens.checked_add(tokens).ok_or_else(overflow)?;
            for run in self.matched.chunk_by(|left, right| left == right) {
                let pattern = run[0];
                self.counts
                    .add((slot, pattern, SlotCount::Matches), run.len())?;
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

/// Counts matches per section label, followed by an unlabelled slot.
pub struct SectionTally {
    labels: Vec<(String, roaring::RoaringTreemap)>,
    tally: SlotTally,
    active: Vec<u32>,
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
        Ok(Self {
            tally: SlotTally::new(labels.len() + 1, resident_key_limit, merge_fan_in, budget)?,
            labels,
            active: Vec::new(),
        })
    }

    /// Counts one admitted sentence of `document` under every label covering
    /// it, or under the unlabelled slot, with one pattern ordinal per
    /// published match. Sentences must arrive in corpus order.
    pub fn observe(
        &mut self,
        sentence: u64,
        document: u64,
        tokens: usize,
        matched_patterns: impl Iterator<Item = u64>,
    ) -> io::Result<()> {
        self.active.clear();
        for (slot, (_, covered)) in (0u32..).zip(&self.labels) {
            if covered.contains(sentence) {
                self.active.push(slot);
            }
        }
        if self.active.is_empty() {
            self.active.push(self.labels.len() as u32);
        }
        self.tally
            .observe(&self.active, document, tokens, matched_patterns)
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
            labels: self.labels.into_iter().map(|(label, _)| label).collect(),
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
    values: Vec<String>,
    documents: Vec<(std::ops::Range<u64>, Box<[u32]>)>,
    cursor: usize,
    tally: SlotTally,
}

impl MetadataValueTally {
    /// `documents` lists each document's corpus sentence range and its values
    /// for `key`, in corpus order; a document with no value lists none.
    /// Spilled runs reserve from `budget`.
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
        let (ranges, values): (Vec<_>, Vec<_>) = documents.into_iter().unzip();
        let slots = lingrep_corpus::ValueSlots::number(values).map_err(io::Error::other)?;
        let mut documents = Vec::<(std::ops::Range<u64>, Box<[u32]>)>::new();
        for (range, document_slots) in ranges.into_iter().zip(slots.documents()) {
            if documents
                .last()
                .is_some_and(|(previous, _)| range.start < previous.end)
            {
                return Err(io::Error::other(
                    "document sentence ranges are not in corpus order",
                ));
            }
            if !range.is_empty() {
                documents.push((range, document_slots.clone()));
            }
        }
        let values = slots.values().to_vec();
        Ok(Self {
            key,
            tally: SlotTally::new(values.len() + 1, resident_key_limit, merge_fan_in, budget)?,
            values,
            documents,
            cursor: 0,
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
        if !self
            .documents
            .get(self.cursor)
            .is_some_and(|(range, _)| range.contains(&sentence))
        {
            self.cursor = self
                .documents
                .partition_point(|(range, _)| range.end <= sentence);
        }
        let Some((range, slots)) = self.documents.get(self.cursor) else {
            return Err(io::Error::other(format!(
                "sentence {sentence} lies outside every document"
            )));
        };
        if !range.contains(&sentence) {
            return Err(io::Error::other(format!(
                "sentence {sentence} lies outside every document"
            )));
        }
        self.tally
            .observe(slots, self.cursor as u64, tokens, matched_patterns)
    }

    /// Merges any spilled runs and returns the records in slot order, one per
    /// slot with at least one admitted sentence. `published` lists the pattern
    /// ordinals to report, each named by `pattern_names[ordinal]`.
    pub fn into_records<'a>(
        self,
        published: &[u64],
        pattern_names: &'a [&'a str],
    ) -> io::Result<MetadataValueRecords<'a>> {
        Ok(MetadataValueRecords {
            key: self.key,
            values: self.values,
            slots: self.tally.into_drain(published, pattern_names)?,
        })
    }
}

pub struct MetadataValueRecords<'a> {
    key: String,
    values: Vec<String>,
    slots: SlotDrain<'a>,
}

impl MetadataValueRecords<'_> {
    pub fn next_record(&mut self) -> io::Result<Option<MetadataValueData>> {
        Ok(self
            .slots
            .next_slot()?
            .map(|(slot, totals, patterns)| MetadataValueData {
                key: self.key.clone(),
                value: self.values.get(slot).cloned(),
                documents_admitted: totals.documents,
                sentences_admitted: totals.sentences,
                tokens_admitted: totals.tokens,
                patterns,
            }))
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
    assert!(rows.values.is_empty());
    let mut top = Vec::new();
    rows.visit(Some(2), |row| -> io::Result<()> {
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
