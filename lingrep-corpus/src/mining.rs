use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::num::NonZeroU64;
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
use crate::{CorpusArtifact, CorpusError, PublicationError, SentenceWindows};

mod dependency;
mod gaps;
mod key;
pub mod significance;

use key::{KeyEncoder, PackedKey};

pub const SCHEMA: &str = "lingrep.mine/v1";
pub const MAX_WIDTH: u8 = u8::MAX;
pub const DEFAULT_WIDTH: u8 = 5;
const MAX_SUBTREE_WIDTH: u8 = 5;
const MAX_MASKED_WIDTH: u8 = f64::MANTISSA_DIGITS as u8;
const UNIT_COUNTS: &str = "unit_counts.jsonl";
const WINDOW_COUNTS: &str = "window_counts.jsonl";
const WINDOWS: &str = "windows.jsonl";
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

pub struct ClassProjection<'a> {
    pub keys: &'a [AttributeKey],
    pub labels: &'a Path,
}

#[derive(Default)]
pub struct MiningShape<'a> {
    pub additional_attributes: &'a [AttributeKey],
    pub topology: MiningTopology,
}

#[derive(Clone, Copy, Default)]
pub enum MiningTopology {
    #[default]
    Contiguous,
    Gapped {
        max_gap: std::num::NonZeroU16,
    },
    DependencySubtree,
}

pub struct PooledMiningRequest<'a> {
    pub lexical: Option<LexicalProjection<'a>>,
    pub classes: Option<ClassProjection<'a>>,
    pub sequences: Option<&'a Path>,
    pub max_sequence_list_bytes: Option<u64>,
    pub destination: &'a Path,
    pub attribute: AttributeKey,
    pub max_width: u8,
    pub min_support: u64,
    pub bitmaps: bool,
    pub include_units: Option<&'a Path>,
    pub max_temp_bytes: u64,
}

#[derive(Clone, Copy, Serialize, JsonSchema)]
pub struct MiningWindows {
    pub size: NonZeroU64,
    pub position_basis: MiningWindowPositionBasis,
}

#[derive(Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MiningWindowPositionBasis {
    AdmittedTokens,
    AllTokens,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    classified_tokens: Option<u64>,
    patterns: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit_count_rows: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window_count_rows: Option<u64>,
    peak_temp_bytes: u64,
    spill: MiningSpill,
}

#[derive(Serialize, JsonSchema)]
struct Selection {
    attribute: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    attributes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_gap: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    topology: Option<&'static str>,
    value_encoding: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    lexical_projection: Option<LexicalSelection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    class_projection: Option<ClassSelection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sequence_list: Option<InputList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    windows: Option<MiningWindows>,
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
struct ClassSelection {
    keys: Vec<String>,
    labels: InputList,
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
    #[serde(flatten)]
    shape: PatternValues<'a>,
    occurrences: u64,
    support: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    bitmap: Option<BitmapReference>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum PatternValues<'a> {
    Sequence {
        values: SequenceValues<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        max_gap: Option<u16>,
        #[serde(skip_serializing_if = "Option::is_none")]
        lexical_mask: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        class_mask: Option<u64>,
    },
    Subtree {
        tree: &'a dependency::Tree,
    },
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

/// Equal strings with different origins are different symbols.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Origin {
    Attribute,
    Lexical,
    Class,
}

impl Origin {
    const fn byte(self) -> u8 {
        self as u8
    }

    const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Attribute),
            1 => Some(Self::Lexical),
            2 => Some(Self::Class),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Symbol {
    Scalar { value: Arc<str>, origin: Origin },
    Tuple(Arc<[Arc<str>]>),
}

impl Serialize for Symbol {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Scalar { value, origin } => (value, origin.byte()).serialize(serializer),
            Self::Tuple(values) => (values,).serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Symbol {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{Error, SeqAccess, Visitor};

        struct SpillSymbol;

        impl<'de> Visitor<'de> for SpillSymbol {
            type Value = Symbol;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a scalar spill symbol or a wrapped tuple")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut fields: A) -> Result<Symbol, A::Error> {
                match fields.size_hint() {
                    Some(2) => Ok(Symbol::Scalar {
                        value: fields
                            .next_element()?
                            .ok_or_else(|| A::Error::invalid_length(0, &self))?,
                        origin: fields
                            .next_element()?
                            .and_then(Origin::from_byte)
                            .ok_or_else(|| A::Error::invalid_length(1, &self))?,
                    }),
                    Some(1) => Ok(Symbol::Tuple(
                        fields
                            .next_element()?
                            .ok_or_else(|| A::Error::invalid_length(0, &self))?,
                    )),
                    _ => Err(A::Error::custom("invalid spill symbol field count")),
                }
            }
        }

        deserializer.deserialize_seq(SpillSymbol)
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum SequenceValues<T> {
    Scalars(Vec<T>),
    Tuples(Vec<Vec<T>>),
    Mixed(Vec<SequencePosition<T>>),
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum SequencePosition<T> {
    Scalar(T),
    Tuple(Vec<T>),
}

type Sequence = Vec<Symbol>;

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
enum MiningKey {
    Discovered(Sequence),
    Selected(u64),
    Subtree(PackedKey),
    PackedSequence(PackedKey),
    SelectedWindow {
        sequence_id: u64,
        document_ordinal: u32,
        window_ordinal: u64,
    },
}

#[derive(PartialEq)]
enum DiscoveredPattern {
    Sequence(Sequence),
    Subtree(PackedKey),
    PackedSequence(PackedKey),
}

type Counts = SortedRunCounts<(MiningKey, u32)>;

#[derive(Serialize)]
struct UnitCount {
    sequence_id: u64,
    unit: u32,
    count: u64,
}

#[derive(Serialize)]
struct WindowCount {
    sequence_id: u64,
    document_ordinal: u32,
    window_ordinal: u64,
    count: u64,
}

#[derive(Serialize)]
struct WindowTotals {
    document_ordinal: u32,
    window_ordinal: u64,
    tokens: u64,
    sentences: u64,
}

impl WindowTotals {
    fn record(
        current: &mut Option<Self>,
        output: &mut ComponentWriter,
        document_ordinal: u32,
        window_ordinal: u64,
        words: u64,
    ) -> io::Result<()> {
        if current.as_ref().is_some_and(|window| {
            window.document_ordinal != document_ordinal || window.window_ordinal != window_ordinal
        }) && let Some(window) = current.take()
        {
            write_json_line(output, &window)?;
        }
        let window = current.get_or_insert(Self {
            document_ordinal,
            window_ordinal,
            tokens: 0,
            sentences: 0,
        });
        add_count(&mut window.tokens, words)?;
        add_count(&mut window.sentences, 1)
    }
}

#[derive(Deserialize)]
struct RequestedSequence {
    values: Vec<SequencePosition<Arc<str>>>,
    max_gap: Option<u16>,
    lexical_mask: Option<u64>,
    class_mask: Option<u64>,
}

#[derive(Clone, Copy)]
struct Masks {
    lexical: bool,
    class: bool,
}

impl Masks {
    const fn any(self) -> bool {
        self.lexical || self.class
    }
}

impl RequestedSequence {
    fn into_key(
        self,
        max_width: usize,
        max_gap: u16,
        arity: usize,
        masks: Masks,
    ) -> io::Result<Sequence> {
        let (mut lexical, mut class) =
            (self.lexical_mask.unwrap_or(0), self.class_mask.unwrap_or(0));
        let width = self.values.len();
        let fits = |mask: u64| mask.checked_shr(width as u32).unwrap_or(0) == 0;
        if !(1..=max_width).contains(&width)
            || self.max_gap.is_some_and(|gap| gap != max_gap)
            || self.lexical_mask.is_some() != masks.lexical
            || self.class_mask.is_some() != masks.class
            || !fits(lexical)
            || !fits(class)
            || lexical & class != 0
        {
            return Err(io::Error::other(
                "expected a nonempty sequence within --max-width with the selected gap, a lexical_mask only with --lexical-values, a class_mask only with --class-labels, and no position set in both",
            ));
        }
        self.values
            .into_iter()
            .map(|value| {
                let origin = if lexical & 1 != 0 {
                    Origin::Lexical
                } else if class & 1 != 0 {
                    Origin::Class
                } else {
                    Origin::Attribute
                };
                lexical >>= 1;
                class >>= 1;
                match value {
                    SequencePosition::Scalar(value) if arity == 1 || origin != Origin::Attribute => {
                        Ok(Symbol::Scalar { value, origin })
                    }
                    SequencePosition::Tuple(values)
                        if arity > 1 && origin == Origin::Attribute && values.len() == arity =>
                    {
                        Ok(Symbol::Tuple(values.into()))
                    }
                    _ => Err(io::Error::other(
                        "sequence values must match the selected mining attributes, lexical_mask and class_mask",
                    )),
                }
            })
            .collect()
    }
}

#[derive(Deserialize)]
struct RequestedSubtree {
    tree: dependency::Tree,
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
            classes: None,
            sequences: None,
            max_sequence_list_bytes: None,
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
    stage_mining_shapes(corpora, request, MiningShape::default(), pool, cancellation)
}

pub fn stage_mining_shapes(
    corpora: &[MiningCorpus<'_>],
    request: PooledMiningRequest<'_>,
    shape: MiningShape<'_>,
    pool: Arc<rayon::ThreadPool>,
    cancellation: &CancellationFlag,
) -> Result<StagedMining, MiningError> {
    stage_mining_with_windows(corpora, request, shape, None, pool, cancellation)
}

pub fn stage_mining_with_windows(
    corpora: &[MiningCorpus<'_>],
    request: PooledMiningRequest<'_>,
    shape: MiningShape<'_>,
    windows: Option<MiningWindows>,
    pool: Arc<rayon::ThreadPool>,
    cancellation: &CancellationFlag,
) -> Result<StagedMining, MiningError> {
    if windows.is_some() && request.sequences.is_none() {
        return Err(MiningError::Argument(
            "window counts require a fixed sequence list".into(),
        ));
    }
    let graph = matches!(shape.topology, MiningTopology::DependencySubtree);
    let width_limit = if graph {
        MAX_SUBTREE_WIDTH
    } else if request.lexical.is_some() || request.classes.is_some() {
        MAX_MASKED_WIDTH
    } else {
        MAX_WIDTH
    };
    if !(1..=width_limit).contains(&request.max_width) || request.min_support == 0 {
        return Err(MiningError::Argument(format!(
            "expected a width from 1 to {width_limit} for the selected topology and positive minimum support"
        )));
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
    let max_gap = match shape.topology {
        MiningTopology::Gapped { max_gap } => max_gap.get(),
        _ => 0,
    };
    let base_keys = std::iter::once(&request.attribute)
        .chain(shape.additional_attributes)
        .collect::<Vec<_>>();
    let tuple = base_keys.len() > 1;
    if graph && request.lexical.is_some() {
        return Err(MiningError::Argument(
            "lexical replacement requires a token sequence".into(),
        ));
    }
    if graph && request.classes.is_some() {
        return Err(MiningError::Argument(
            "class labels require a token sequence".into(),
        ));
    }
    if base_keys.iter().collect::<HashSet<_>>().len() != base_keys.len() {
        return Err(MiningError::Argument("duplicate mining attribute".into()));
    }
    let lexical = request
        .lexical
        .as_ref()
        .map(|lexical| {
            let (values, input) = if lexical.by.is_some() {
                let mut pairs = HashMap::<String, HashSet<String>>::new();
                let input = read_input_list(
                    lexical.values,
                    Some(DEFAULT_MAX_LIST_BYTES),
                    cancellation,
                    |_, row| {
                        let [qualifier, value] = serde_json::from_slice::<[String; 2]>(row)?;
                        pairs.entry(qualifier).or_default().insert(value);
                        Ok(())
                    },
                )?;
                (LexicalValues::Pairs(pairs), input)
            } else {
                let mut strings = HashSet::new();
                let input = read_input_list(
                    lexical.values,
                    Some(DEFAULT_MAX_LIST_BYTES),
                    cancellation,
                    |_, row| {
                        strings.insert(serde_json::from_slice::<String>(row)?);
                        Ok(())
                    },
                )?;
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
    let classes = request
        .classes
        .as_ref()
        .map(|classes| read_class_labels(classes, cancellation))
        .transpose()?;
    let masks = Masks {
        lexical: lexical.is_some(),
        class: classes.is_some(),
    };
    let mut selected_widths = [false; MAX_WIDTH as usize + 1];
    let selected = request
        .sequences
        .map(|path| {
            let mut sequences = HashMap::new();
            let mut trees = BTreeMap::new();
            let input = read_input_list(
                path,
                request.max_sequence_list_bytes,
                cancellation,
                |id, row| {
                    if graph {
                        let RequestedSubtree { mut tree } = serde_json::from_slice(row)?;
                        tree.canonicalize(usize::from(request.max_width), base_keys.len())?;
                        if trees.insert(tree, id).is_some() {
                            return Err(io::Error::other("duplicate canonical dependency subtree"));
                        }
                        return Ok(());
                    }
                    let sequence: RequestedSequence = serde_json::from_slice(row)?;
                    let key = sequence.into_key(
                        usize::from(request.max_width),
                        max_gap,
                        base_keys.len(),
                        masks,
                    )?;
                    selected_widths[key.len()] = true;
                    sequences.try_reserve(1).map_err(io::Error::other)?;
                    if sequences.insert(key, id).is_some() {
                        return Err(io::Error::other("duplicate projected sequence"));
                    }
                    Ok(())
                },
            )?;
            Ok::<_, MiningError>((sequences, trees, input))
        })
        .transpose()?;
    let (lexical_values, lexical_selection) = lexical.map_or((None, None), |(values, report)| {
        (Some(values), Some(report))
    });
    let (class_labels, class_selection) = classes.map_or((None, None), |(labels, report)| {
        (Some(labels), Some(report))
    });
    let lexical_len = request
        .lexical
        .as_ref()
        .map_or(0, |lexical| 1 + usize::from(lexical.by.is_some()));
    let (selected_sequences, selected_trees, sequence_list) = selected
        .map_or((None, None, None), |(sequences, trees, report)| {
            (Some(sequences), Some(trees), Some(report))
        });
    let selected_widths = (1..=usize::from(request.max_width))
        .rev()
        .filter(|&width| selected_widths[width])
        .collect::<Vec<_>>();
    let contiguous_width = selected_widths
        .first()
        .copied()
        .unwrap_or(usize::from(request.max_width));
    let sparse_contiguous =
        selected_sequences.is_some() && selected_widths.len() < contiguous_width;
    let dependency_keys = graph.then(|| {
        ["dep.head", "dep.rel"]
            .map(|key| AttributeKey::new(key).expect("canonical dependency attribute"))
    });
    let keys = base_keys
        .iter()
        .copied()
        .chain(request.lexical.as_ref().map(|lexical| &lexical.attribute))
        .chain(
            request
                .lexical
                .as_ref()
                .and_then(|lexical| lexical.by.as_ref()),
        )
        .chain(request.classes.iter().flat_map(|classes| classes.keys))
        .chain(dependency_keys.iter().flatten())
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
        attributes: tuple.then(|| base_keys.iter().map(ToString::to_string).collect()),
        max_gap: (max_gap != 0).then_some(max_gap),
        topology: graph.then_some("basic_dependency_subtree"),
        value_encoding: match (graph, tuple, masks.lexical, masks.class) {
            (true, ..) => "exact_utf8_dependency_tree",
            (false, false, false, false) => "exact_utf8_string_array",
            (false, false, true, false) => "utf8_string_array_with_lexical_mask",
            (false, false, false, true) => "utf8_string_array_with_class_mask",
            (false, false, true, true) => "utf8_string_array_with_lexical_and_class_masks",
            (false, true, false, false) => "exact_utf8_tuple_array",
            (false, true, true, false) => "utf8_tuple_array_with_lexical_mask",
            (false, true, false, true) => "utf8_tuple_array_with_class_mask",
            (false, true, true, true) => "utf8_tuple_array_with_lexical_and_class_masks",
        },
        lexical_projection: lexical_selection,
        class_projection: class_selection,
        sequence_list,
        windows,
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
    let mut class_key = Vec::new();
    let mut key_encoder = KeyEncoder::default();
    let (mut sentences, mut tokens, mut classified) = (0u64, 0u64, 0u64);
    let limits = ExecutionLimits::default();
    let mut window_output = windows
        .map(|_| ComponentWriter::create(&staging.join(WINDOWS)))
        .transpose()?;
    let mut window_totals = None;
    for ((input, corpus), (projection, ordinals)) in
        corpora.iter().zip(&corpus_selections).zip(&projections)
    {
        let (symbol_ordinals, replacement_ordinals) = ordinals.split_at(base_keys.len());
        let (lexical_ordinals, class_ordinals) = replacement_ordinals.split_at(lexical_len);
        let replacements = Replacements {
            lexical: lexical_values
                .as_ref()
                .map(|values| (values, lexical_ordinals)),
            classes: class_labels.as_ref().map(|labels| (labels, class_ordinals)),
        };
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
        let mut sentence_windows = windows
            .map(|windows| {
                let original_positions =
                    matches!(windows.position_basis, MiningWindowPositionBasis::AllTokens)
                        && input.exclusions.is_some();
                let reader = original_positions
                    .then(|| input.artifact.token_reader())
                    .transpose()?;
                Ok::<_, CorpusError>(SentenceWindows::new(windows.size, reader))
            })
            .transpose()?;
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
                let window_ordinal = if let (Some(windows), Some(output)) =
                    (&mut sentence_windows, &mut window_output)
                {
                    let ordinal = windows.assign(&sentence.location, words.len() as u64)?;
                    WindowTotals::record(
                        &mut window_totals,
                        output,
                        document,
                        ordinal,
                        words.len() as u64,
                    )?;
                    Some(ordinal)
                } else {
                    None
                };
                let selected_key = |sequence_id| match window_ordinal {
                    Some(window_ordinal) => MiningKey::SelectedWindow {
                        sequence_id,
                        document_ordinal: document,
                        window_ordinal,
                    },
                    None => MiningKey::Selected(sequence_id),
                };
                if graph {
                    let [head, relation] = replacement_ordinals else {
                        return Err(io::Error::other("missing basic dependency projection").into());
                    };
                    let symbols = (0..words.len())
                        .map(|index| {
                            words.token(index).and_then(|token| {
                                project_token(
                                    token,
                                    symbol_ordinals,
                                    &replacements,
                                    &mut interner,
                                    &mut class_key,
                                )
                            })
                        })
                        .collect::<Vec<_>>();
                    dependency::visit(
                        words,
                        *head,
                        *relation,
                        symbols,
                        usize::from(request.max_width),
                        &mut MiningWork::new(cancellation),
                        |tree| {
                            let key = if let Some(selected) = &selected_trees {
                                let Some(&id) = selected.get(&tree) else {
                                    return Ok(());
                                };
                                selected_key(id)
                            } else {
                                MiningKey::Subtree(key_encoder.tree(&tree))
                            };
                            counts.add((key, unit), 1)
                        },
                    )?;
                    add_count(&mut tokens, words.len() as u64)?;
                    add_count(&mut sentences, 1)?;
                    continue;
                }
                let mut record = |window: &[Symbol], occurrences| {
                    let key = if let Some(selected) = &selected_sequences {
                        let Some(&id) = selected.get(window) else {
                            return Ok(());
                        };
                        selected_key(id)
                    } else if tuple || max_gap > 0 {
                        MiningKey::PackedSequence(key_encoder.sequence(window))
                    } else {
                        MiningKey::Discovered(window.to_vec())
                    };
                    counts.add((key, unit), occurrences)
                };
                let mut project = |index| {
                    let symbol = words.token(index).and_then(|token| {
                        project_token(
                            token,
                            symbol_ordinals,
                            &replacements,
                            &mut interner,
                            &mut class_key,
                        )
                    });
                    if matches!(
                        symbol,
                        Some(Symbol::Scalar {
                            origin: Origin::Class,
                            ..
                        })
                    ) {
                        classified += 1;
                    }
                    symbol
                };
                if max_gap > 0 {
                    let symbols = (0..words.len()).map(&mut project).collect::<Vec<_>>();
                    gaps::visit(
                        &symbols,
                        usize::from(request.max_width),
                        max_gap,
                        &mut MiningWork::new(cancellation),
                        record,
                    )?;
                    add_count(&mut tokens, words.len() as u64)?;
                    add_count(&mut sentences, 1)?;
                    continue;
                }
                let mut history = Vec::with_capacity(contiguous_width.min(words.len()));
                for index in 0..words.len() {
                    if index.is_multiple_of(4096) {
                        check_cancelled(cancellation)?;
                    }
                    let Some(symbol) = project(index) else {
                        history.clear();
                        continue;
                    };
                    if history.len() == contiguous_width {
                        history.remove(0);
                    }
                    history.push(symbol);
                    if sparse_contiguous {
                        for &width in &selected_widths {
                            if let Some(start) = history.len().checked_sub(width) {
                                record(&history[start..], 1)?;
                            }
                        }
                    } else {
                        for start in 0..history.len() {
                            record(&history[start..], 1)?;
                        }
                    }
                }
                add_count(&mut tokens, words.len() as u64)?;
                add_count(&mut sentences, 1)?;
            }
        }
    }
    check_cancelled(cancellation)?;
    drop(interner);
    if let Some(mut output) = window_output {
        if let Some(window) = window_totals {
            write_json_line(&mut output, &window)?;
        }
        components.insert(WINDOWS, output.finish()?);
    }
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
        let path = if windows.is_some() {
            WINDOW_COUNTS
        } else {
            UNIT_COUNTS
        };
        let mut output = ComponentWriter::create(&staging.join(path))?;
        let mut rows = 0;
        while let Some(((key, unit), count)) = drain.next_entry()? {
            check_cancelled(cancellation)?;
            let count = count as u64;
            match key {
                MiningKey::Selected(sequence_id) => write_json_line(
                    &mut output,
                    &UnitCount {
                        sequence_id,
                        unit,
                        count,
                    },
                )?,
                MiningKey::SelectedWindow {
                    sequence_id,
                    document_ordinal,
                    window_ordinal,
                } => write_json_line(
                    &mut output,
                    &WindowCount {
                        sequence_id,
                        document_ordinal,
                        window_ordinal,
                        count,
                    },
                )?,
                _ => return Err(io::Error::other("expected a selected sequence ID").into()),
            }
            add_count(&mut rows, 1)?;
        }
        components.insert(path, output.finish()?);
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
            let key = match key {
                MiningKey::Discovered(sequence) => DiscoveredPattern::Sequence(sequence),
                MiningKey::Subtree(tree) => DiscoveredPattern::Subtree(tree),
                MiningKey::PackedSequence(sequence) => DiscoveredPattern::PackedSequence(sequence),
                MiningKey::Selected(_) | MiningKey::SelectedWindow { .. } => {
                    return Err(io::Error::other("expected a discovered pattern").into());
                }
            };
            if aggregate.key.as_ref() != Some(&key) {
                if aggregate.write(
                    request.min_support,
                    masks,
                    tuple,
                    selection.max_gap,
                    &mut patterns_output,
                    bitmap_output.as_mut(),
                )? {
                    add_count(&mut patterns, 1)?;
                }
                aggregate = PatternAggregate {
                    key: Some(key),
                    ..PatternAggregate::default()
                };
            }
            add_count(&mut aggregate.occurrences, count as u64)?;
            aggregate.units.insert(unit);
        }
        if aggregate.write(
            request.min_support,
            masks,
            tuple,
            selection.max_gap,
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
            classified_tokens: class_labels.is_some().then_some(classified),
            patterns,
            unit_count_rows: unit_count_rows.filter(|_| windows.is_none()),
            window_count_rows: unit_count_rows.filter(|_| windows.is_some()),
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

struct ClassLabels(HashMap<Box<[u8]>, Arc<str>>);

impl ClassLabels {
    fn label(
        &self,
        token: BoundToken<'_>,
        ordinals: &[AttributeOrdinal],
        key: &mut Vec<u8>,
    ) -> Option<Arc<str>> {
        key.clear();
        for &ordinal in ordinals {
            let Some(AttributeValueRef::Scalar(value)) = token.value(ordinal) else {
                return None;
            };
            push_class_key_value(key, value);
        }
        self.0.get(key.as_slice()).cloned()
    }
}

fn push_class_key_value(key: &mut Vec<u8>, value: &str) {
    key.extend_from_slice(&(value.len() as u64).to_le_bytes());
    key.extend_from_slice(value.as_bytes());
}

fn read_class_labels(
    classes: &ClassProjection<'_>,
    cancellation: &CancellationFlag,
) -> Result<(ClassLabels, ClassSelection), MiningError> {
    let arity = classes.keys.len();
    if arity == 0 {
        return Err(MiningError::Argument(
            "class labels require at least one class key".into(),
        ));
    }
    let mut labels = HashMap::new();
    let mut key = Vec::new();
    let input = read_input_list(
        classes.labels,
        Some(DEFAULT_MAX_LIST_BYTES),
        cancellation,
        |_, row| {
            let (values, label) =
                serde_json::from_slice::<(SequencePosition<String>, String)>(row)?;
            key.clear();
            match values {
                SequencePosition::Scalar(value) if arity == 1 => {
                    push_class_key_value(&mut key, &value);
                }
                SequencePosition::Tuple(values) if arity > 1 && values.len() == arity => {
                    for value in &values {
                        push_class_key_value(&mut key, value);
                    }
                }
                _ => {
                    return Err(io::Error::other(if arity == 1 {
                        "expected a [key, label] row whose class key is a string".to_owned()
                    } else {
                        format!(
                            "expected a [key, label] row whose class key is an array of {arity} strings"
                        )
                    }));
                }
            }
            labels.try_reserve(1).map_err(io::Error::other)?;
            if labels
                .insert(key.as_slice().into(), Arc::from(label))
                .is_some()
            {
                return Err(io::Error::other("duplicate class key"));
            }
            Ok(())
        },
    )?;
    Ok((
        ClassLabels(labels),
        ClassSelection {
            keys: classes.keys.iter().map(ToString::to_string).collect(),
            labels: input,
        },
    ))
}

struct Replacements<'a> {
    lexical: Option<(&'a LexicalValues, &'a [AttributeOrdinal])>,
    classes: Option<(&'a ClassLabels, &'a [AttributeOrdinal])>,
}

fn project_token(
    token: BoundToken<'_>,
    ordinals: &[AttributeOrdinal],
    replacements: &Replacements<'_>,
    interner: &mut HashSet<Arc<str>>,
    class_key: &mut Vec<u8>,
) -> Option<Symbol> {
    let mut intern = |value: &str| {
        if let Some(symbol) = interner.get(value) {
            Arc::clone(symbol)
        } else {
            let symbol: Arc<str> = Arc::from(value);
            interner.insert(Arc::clone(&symbol));
            symbol
        }
    };
    if let Some((values, lexical_ordinals)) = replacements.lexical
        && let Some((&ordinal, qualifiers)) = lexical_ordinals.split_first()
        && let Some(AttributeValueRef::Scalar(value)) = token.value(ordinal)
        && values.contains(token, qualifiers.first().copied(), value)
    {
        return Some(Symbol::Scalar {
            value: intern(value),
            origin: Origin::Lexical,
        });
    }
    if let Some((labels, class_ordinals)) = replacements.classes
        && let Some(label) = labels.label(token, class_ordinals, class_key)
    {
        return Some(Symbol::Scalar {
            value: label,
            origin: Origin::Class,
        });
    }
    if let [ordinal] = ordinals {
        match token.value(*ordinal) {
            Some(AttributeValueRef::Scalar(value)) => Some(Symbol::Scalar {
                value: intern(value),
                origin: Origin::Attribute,
            }),
            _ => None,
        }
    } else {
        let values = ordinals
            .iter()
            .map(|ordinal| match token.value(*ordinal) {
                Some(AttributeValueRef::Scalar(value)) => Some(intern(value)),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Symbol::Tuple(values.into()))
    }
}

const MIB: u64 = 1024 * 1024;
const MAX_LIST_ROW_BYTES: u64 = 8 * MIB;
const DEFAULT_MAX_LIST_BYTES: u64 = 64 * MIB;

fn open_input(path: &Path) -> Result<File, MiningError> {
    File::open(path).map_err(|source| MiningError::Input {
        path: path.to_owned(),
        source,
    })
}

fn read_input_list(
    path: &Path,
    max_bytes: Option<u64>,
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
        if read > MAX_LIST_ROW_BYTES {
            return Err(error(format!(
                "row exceeds {} MiB",
                MAX_LIST_ROW_BYTES / MIB
            )));
        }
        if let Some(max_bytes) = max_bytes
            && bytes > max_bytes
        {
            return Err(error(format!("list exceeds {max_bytes} bytes")));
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

const MAX_SENTENCE_MINING_STEPS: u32 = 4_000_000_000;

struct MiningWork<'a> {
    cancellation: &'a CancellationFlag,
    steps: u32,
}

impl<'a> MiningWork<'a> {
    fn new(cancellation: &'a CancellationFlag) -> Self {
        Self {
            cancellation,
            steps: 0,
        }
    }

    fn step(&mut self) -> io::Result<()> {
        if self.steps.is_multiple_of(4096) {
            check_cancelled(self.cancellation)?;
        }
        if self.steps == MAX_SENTENCE_MINING_STEPS {
            return Err(io::Error::other(format!(
                "a sentence exceeded the mining work limit of {MAX_SENTENCE_MINING_STEPS} steps; lower --max-width or --max-gap"
            )));
        }
        self.steps += 1;
        Ok(())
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
    key: Option<DiscoveredPattern>,
    occurrences: u64,
    units: RoaringBitmap,
}

impl PatternAggregate {
    fn write(
        &self,
        min_support: u64,
        masks: Masks,
        tuple: bool,
        max_gap: Option<u16>,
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
        let key = self
            .key
            .as_ref()
            .ok_or_else(|| io::Error::other("missing mined pattern key"))?;
        let tree;
        let decoded;
        let shape = match key {
            DiscoveredPattern::Subtree(key) => {
                tree = key.decode_tree()?;
                PatternValues::Subtree { tree: &tree }
            }
            DiscoveredPattern::Sequence(sequence) => {
                sequence_pattern_values(sequence, masks, tuple, max_gap)?
            }
            DiscoveredPattern::PackedSequence(key) => {
                decoded = key.decode_sequence()?;
                sequence_pattern_values(&decoded, masks, tuple, max_gap)?
            }
        };
        write_json_line(
            rows,
            &Pattern {
                shape,
                occurrences: self.occurrences,
                support,
                bitmap,
            },
        )?;
        Ok(true)
    }
}

fn sequence_pattern_values(
    sequence: &[Symbol],
    masks: Masks,
    tuple: bool,
    max_gap: Option<u16>,
) -> io::Result<PatternValues<'_>> {
    let mask = |wanted| {
        sequence
            .iter()
            .enumerate()
            .fold(0, |mask, (position, symbol)| {
                let set = matches!(symbol, Symbol::Scalar { origin, .. } if *origin == wanted);
                mask | (u64::from(set) << position)
            })
    };
    Ok(PatternValues::Sequence {
        values: if tuple && masks.any() {
            SequenceValues::Mixed(
                sequence
                    .iter()
                    .map(|symbol| match symbol {
                        Symbol::Tuple(values) => {
                            SequencePosition::Tuple(values.iter().map(AsRef::as_ref).collect())
                        }
                        Symbol::Scalar { value, .. } => SequencePosition::Scalar(value.as_ref()),
                    })
                    .collect(),
            )
        } else if tuple {
            SequenceValues::Tuples(
                sequence
                    .iter()
                    .map(|symbol| match symbol {
                        Symbol::Tuple(values) => Ok(values.iter().map(AsRef::as_ref).collect()),
                        Symbol::Scalar { .. } => {
                            Err(io::Error::other("expected a tuple mining symbol"))
                        }
                    })
                    .collect::<io::Result<_>>()?,
            )
        } else {
            SequenceValues::Scalars(
                sequence
                    .iter()
                    .map(|symbol| match symbol {
                        Symbol::Scalar { value, .. } => Ok(value.as_ref()),
                        Symbol::Tuple(_) => {
                            Err(io::Error::other("expected a scalar mining symbol"))
                        }
                    })
                    .collect::<io::Result<_>>()?,
            )
        },
        max_gap,
        lexical_mask: masks.lexical.then(|| mask(Origin::Lexical)),
        class_mask: masks.class.then(|| mask(Origin::Class)),
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_sentence_can_spend_more_than_a_million_mining_steps() {
        let cancellation = CancellationFlag::new();
        let mut work = MiningWork::new(&cancellation);
        for _ in 0..=1_000_000 {
            work.step().unwrap();
        }
    }

    #[test]
    fn mining_symbols_round_trip_through_forced_spill_runs() {
        let scalar = Symbol::Scalar {
            value: Arc::from("word"),
            origin: Origin::Class,
        };
        let tuple = Symbol::Tuple(Arc::from([Arc::from("NOUN"), Arc::from("word")]));
        let mut counts = Counts::with_policy(
            SpillPolicy {
                max_pending_bytes: 1024,
                max_pending_keys: 1,
                merge_fan_in: 2,
            },
            Arc::new(TempBudget::new(64 * 1024)),
        )
        .expect("create temporary mining runs");
        let scalar_key = (MiningKey::Discovered(vec![scalar]), 0);
        let tuple_key = (MiningKey::Discovered(vec![tuple]), 1);
        counts.add(tuple_key.clone(), 2).expect("add tuple");
        counts.add(scalar_key.clone(), 3).expect("add scalar");
        let mut drain = counts.into_sorted_drain().expect("merge spill runs");
        assert!(drain.snapshot().runs_created_total() > 1);
        assert_eq!(
            drain.next_entry().expect("decode spilled scalar"),
            Some((scalar_key, 3))
        );
        assert_eq!(
            drain.next_entry().expect("decode spilled tuple"),
            Some((tuple_key, 2))
        );
        assert_eq!(drain.next_entry().expect("finish spill"), None);
    }
}
