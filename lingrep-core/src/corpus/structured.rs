//! Structured corpus events and the single sentence-admission boundary.

use super::divisions::{
    MAX_ACTIVE_DIVISIONS, MAX_DIVISION_DEPTH, MAX_DIVISION_KINDS, MAX_STRUCTURAL_CONTEXT_BYTES,
};
use super::{Division, DivisionId, DivisionObservation, StructuralContext};
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::Arc;

use crate::scope::{DocumentOutcome, ScopeClause, Verdict};

use super::scope_observation::ScopeCounts;

pub const MAX_METADATA_FIELDS: usize = 256;
pub const MAX_METADATA_ARRAY_ELEMENTS: usize = 1_024;
pub const MAX_METADATA_KEY_BYTES: usize = 256;
pub const MAX_METADATA_SCALAR_BYTES: usize = 64 * 1_024;
pub const MAX_OPAQUE_METADATA_BYTES: usize = 1_024 * 1_024;

macro_rules! corpus_id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u64);

        impl $name {
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }

            pub const fn new(value: u64) -> Self {
                Self(value)
            }
        }
    };
}

corpus_id!(DocumentId);
corpus_id!(SentenceId);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataScalar {
    String(String),
    Number(String),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataValue {
    Scalar(MetadataScalar),
    Scalars(Box<[MetadataScalar]>),
    Opaque(serde_json::Value),
}

pub type Metadata = Box<[(String, MetadataValue)]>;

#[derive(Clone, Debug)]
enum OwnerSelection {
    /// No fields selected for this owner; the owner key is omitted from output.
    Omitted,
    /// Sorted, unique field names selected for this owner; the owner key is
    /// always emitted (possibly as an empty object when fields are absent).
    Selected(Box<[String]>),
}

impl OwnerSelection {
    fn from_sorted(keys: Vec<String>) -> Self {
        if keys.is_empty() {
            Self::Omitted
        } else {
            Self::Selected(keys.into_boxed_slice())
        }
    }

    fn is_selected(&self) -> bool {
        matches!(self, Self::Selected(_))
    }
}

#[derive(Clone, Debug)]
enum DivisionSelection {
    /// No division selectors requested; `"divisions"` is omitted from output.
    Omitted,
    /// Non-empty map from division kind to sorted, unique field names.
    Selected(BTreeMap<String, Box<[String]>>),
}

impl DivisionSelection {
    fn from_map(kinds: BTreeMap<String, Vec<String>>) -> Self {
        if kinds.is_empty() {
            Self::Omitted
        } else {
            Self::Selected(
                kinds
                    .into_iter()
                    .map(|(kind, keys)| (kind, keys.into_boxed_slice()))
                    .collect(),
            )
        }
    }
}

#[derive(Clone, Debug)]
pub struct SourceMetadataProjection {
    keys: Box<[String]>,
    document: OwnerSelection,
    sentence: OwnerSelection,
    divisions: DivisionSelection,
}

enum MetadataOwner<'a> {
    Document(&'a str),
    Sentence(&'a str),
    Division(&'a str, &'a str),
}

fn metadata_owner(key: &str) -> io::Result<MetadataOwner<'_>> {
    let owner = if let Some(name) = key
        .strip_prefix("@document.")
        .filter(|name| !name.is_empty())
    {
        MetadataOwner::Document(name)
    } else if let Some(name) = key
        .strip_prefix("@sentence.")
        .filter(|name| !name.is_empty())
    {
        MetadataOwner::Sentence(name)
    } else if let Some(rest) = key.strip_prefix("@division(") {
        let Some((kind, name)) = rest.split_once(").") else {
            return Err(invalid_metadata(
                "source metadata projection",
                "expected @division(KIND).KEY",
            ));
        };
        super::divisions::validate_kind(kind)?;
        if name.is_empty() {
            return Err(invalid_metadata(
                "source metadata projection",
                "division metadata key is empty",
            ));
        }
        MetadataOwner::Division(kind, name)
    } else {
        return Err(invalid_metadata(
            "source metadata projection",
            "use @document.KEY, @sentence.KEY or @division(KIND).KEY; metadata has no implicit inheritance",
        ));
    };
    let name = match owner {
        MetadataOwner::Document(name)
        | MetadataOwner::Sentence(name)
        | MetadataOwner::Division(_, name) => name,
    };
    if name.len() > 256 {
        return Err(invalid_metadata(
            "source metadata projection",
            "metadata key exceeds 256 bytes",
        ));
    }
    Ok(owner)
}

impl SourceMetadataProjection {
    pub fn new(mut keys: Vec<String>) -> io::Result<Self> {
        keys.sort_unstable();
        if keys.len() > MAX_METADATA_FIELDS
            || keys
                .iter()
                .any(|key| key.is_empty() || key.len() > MAX_METADATA_KEY_BYTES + 272)
            || keys.windows(2).any(|pair| pair[0] == pair[1])
        {
            return Err(invalid_metadata(
                "source metadata projection",
                "requires at most 256 unique bounded selectors",
            ));
        }
        let mut document_keys = Vec::new();
        let mut sentence_keys = Vec::new();
        let mut division_keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for key in &keys {
            match metadata_owner(key)? {
                MetadataOwner::Document(name) => document_keys.push(name.to_owned()),
                MetadataOwner::Sentence(name) => sentence_keys.push(name.to_owned()),
                MetadataOwner::Division(kind, name) => {
                    division_keys
                        .entry(kind.to_owned())
                        .or_default()
                        .push(name.to_owned());
                }
            }
        }
        Ok(Self {
            keys: keys.into_boxed_slice(),
            document: OwnerSelection::from_sorted(document_keys),
            sentence: OwnerSelection::from_sorted(sentence_keys),
            divisions: DivisionSelection::from_map(division_keys),
        })
    }
    pub fn keys(&self) -> &[String] {
        &self.keys
    }
    pub fn needs_divisions(&self) -> bool {
        matches!(self.divisions, DivisionSelection::Selected(_))
    }

    /// Projects selected values under their actual owners, preserving division identities.
    pub fn project(
        &self,
        document: &Metadata,
        sentence: &Metadata,
        structure: &StructuralContext,
    ) -> io::Result<serde_json::Map<String, serde_json::Value>> {
        let mut object = serde_json::Map::new();
        if let OwnerSelection::Selected(keys) = &self.document {
            let mut document_fields = serde_json::Map::new();
            for key in keys {
                if let Some((_, value)) = document.iter().find(|(name, _)| name == key) {
                    document_fields.insert(key.clone(), value.to_json());
                }
            }
            object.insert("document".into(), document_fields.into());
        }
        if let OwnerSelection::Selected(keys) = &self.sentence {
            let mut sentence_fields = serde_json::Map::new();
            for key in keys {
                if let Some((_, value)) = sentence.iter().find(|(name, _)| name == key) {
                    sentence_fields.insert(key.clone(), value.to_json());
                }
            }
            object.insert("sentence".into(), sentence_fields.into());
        }
        if let DivisionSelection::Selected(kinds) = &self.divisions {
            for kind in kinds.keys() {
                if !structure.observes(kind) {
                    return Err(invalid_metadata(
                        "source metadata projection",
                        &format!("division kind `{kind}` is unavailable"),
                    ));
                }
            }
            let mut divisions = Vec::new();
            for division in &structure.divisions {
                let Some(keys) = kinds.get(division.kind.as_str()) else {
                    continue;
                };
                let metadata = division
                    .metadata
                    .iter()
                    .filter(|(key, _)| keys.binary_search(key).is_ok())
                    .map(|(key, value)| (key.clone(), value.to_json()))
                    .collect::<serde_json::Map<_, _>>();
                divisions.push(serde_json::json!({"id":division.id.0,"kind":division.kind,"parent_id":division.parent_id.map(|id|id.0),"source_id":division.source_id,"metadata":metadata}));
            }
            object.insert("divisions".into(), divisions.into());
        }
        self.validate_output(&object)?;
        Ok(object)
    }

    pub fn validate_output(
        &self,
        object: &serde_json::Map<String, serde_json::Value>,
    ) -> io::Result<()> {
        let expected_owners = usize::from(self.document.is_selected())
            + usize::from(self.sentence.is_selected())
            + usize::from(self.needs_divisions());
        if object.len() != expected_owners {
            return Err(invalid_metadata(
                "source metadata projection",
                "owner selection differs from the run",
            ));
        }
        for (owner, selection) in [("document", &self.document), ("sentence", &self.sentence)] {
            let OwnerSelection::Selected(keys) = selection else {
                continue;
            };
            let Some(fields) = object.get(owner).and_then(serde_json::Value::as_object) else {
                return Err(invalid_metadata(
                    "source metadata projection",
                    "selected owner must be an object",
                ));
            };
            if fields.keys().any(|key| keys.binary_search(key).is_err()) {
                return Err(invalid_metadata(
                    "source metadata projection",
                    "unselected metadata field",
                ));
            }
        }
        if let DivisionSelection::Selected(kinds) = &self.divisions {
            let Some(divisions) = object
                .get("divisions")
                .and_then(serde_json::Value::as_array)
            else {
                return Err(invalid_metadata(
                    "source metadata projection",
                    "divisions must be a list",
                ));
            };
            if divisions.len() > MAX_ACTIVE_DIVISIONS {
                return Err(invalid_metadata(
                    "source metadata projection",
                    "too many active divisions",
                ));
            }
            let mut previous = None;
            for division in divisions {
                let Some(division) = division.as_object() else {
                    return Err(invalid_metadata(
                        "source metadata projection",
                        "division must be an object",
                    ));
                };
                let Some(id) = division.get("id").and_then(serde_json::Value::as_u64) else {
                    return Err(invalid_metadata(
                        "source metadata projection",
                        "division ID must be an unsigned integer",
                    ));
                };
                let Some(kind) = division.get("kind").and_then(serde_json::Value::as_str) else {
                    return Err(invalid_metadata(
                        "source metadata projection",
                        "division kind must be present",
                    ));
                };
                let Some(keys) = kinds.get(kind) else {
                    return Err(invalid_metadata(
                        "source metadata projection",
                        "unselected division kind",
                    ));
                };
                let Some(metadata) = division
                    .get("metadata")
                    .and_then(serde_json::Value::as_object)
                else {
                    return Err(invalid_metadata(
                        "source metadata projection",
                        "division metadata must be an object",
                    ));
                };
                if division.len() != 5
                    || !division.contains_key("parent_id")
                    || previous.is_some_and(|previous| previous >= id)
                    || metadata.keys().any(|key| keys.binary_search(key).is_err())
                {
                    return Err(invalid_metadata(
                        "source metadata projection",
                        "division fields or identity order are invalid",
                    ));
                }
                if !division["parent_id"].is_null()
                    && division["parent_id"]
                        .as_u64()
                        .is_none_or(|parent| parent >= id)
                {
                    return Err(invalid_metadata(
                        "source metadata projection",
                        "division parent must precede its child",
                    ));
                }
                if !division.get("source_id").is_some_and(|value| {
                    value.is_null()
                        || value
                            .as_str()
                            .is_some_and(|value| !value.is_empty() && value.len() <= 256)
                }) {
                    return Err(invalid_metadata(
                        "source metadata projection",
                        "invalid authored division source ID",
                    ));
                }
                previous = Some(id);
            }
        }
        let bytes = serde_json::to_vec(object).map_err(io::Error::other)?;
        if bytes.len() > MAX_METADATA_SCALAR_BYTES {
            return Err(invalid_metadata(
                "source metadata projection",
                "selected metadata exceeds 64 KiB per sentence",
            ));
        }
        Ok(())
    }
}

impl MetadataValue {
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Scalar(value) => value.to_json(),
            Self::Scalars(values) => {
                serde_json::Value::Array(values.iter().map(MetadataScalar::to_json).collect())
            }
            Self::Opaque(value) => value.clone(),
        }
    }
}

impl MetadataScalar {
    /// The text a `--where` comparison or membership test compares with its
    /// literal, so the string `"1"` and the number `1` compare equal.
    #[must_use]
    pub fn comparison_text(&self) -> String {
        match self {
            Self::String(text) | Self::Number(text) => text.clone(),
            Self::Bool(value) => value.to_string(),
        }
    }

    fn to_json(&self) -> serde_json::Value {
        match self {
            Self::String(value) => serde_json::Value::String(value.clone()),
            Self::Number(value) => value.parse::<serde_json::Number>().map_or_else(
                |_| serde_json::Value::String(value.clone()),
                serde_json::Value::Number,
            ),
            Self::Bool(value) => serde_json::Value::Bool(*value),
        }
    }
}

/// Types a JSON object as document metadata.
///
/// Public because it is the **single** typing rule for both execution paths.
/// The direct reader types frontmatter here; a prepared artifact stores the
/// same object as `document_metadata.metadata_json` and must type it
/// identically, or a `--where` clause would mean two different things
/// depending on how the corpus was read.
///
/// # Errors
///
/// Returns an error when the value is not an object, or when it exceeds the
/// field-count, key-length, scalar-size or array-length bounds.
pub fn metadata_from_json(value: serde_json::Value, context: &str) -> io::Result<Metadata> {
    super::divisions::check_metadata_size(&value)?;
    if value.is_null() {
        return Ok(Box::new([]));
    }
    let serde_json::Value::Object(object) = value else {
        return Err(invalid_metadata(context, "metadata must be an object"));
    };
    if object.len() > MAX_METADATA_FIELDS {
        return Err(invalid_metadata(
            context,
            "metadata has more than 256 fields",
        ));
    }
    let mut fields = object.into_iter().collect::<Vec<_>>();
    fields.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    fields
        .into_iter()
        .map(|(key, value)| {
            if key.len() > MAX_METADATA_KEY_BYTES {
                return Err(invalid_metadata(
                    context,
                    "metadata key exceeds 256 UTF-8 bytes",
                ));
            }
            Ok((key, metadata_value(value, context)?))
        })
        .collect::<io::Result<Vec<_>>>()
        .map(Vec::into_boxed_slice)
}

fn metadata_value(value: serde_json::Value, context: &str) -> io::Result<MetadataValue> {
    match value {
        serde_json::Value::String(value) => {
            scalar_size(value.len(), context)?;
            Ok(MetadataValue::Scalar(MetadataScalar::String(value)))
        }
        serde_json::Value::Number(value) => {
            let value = value.to_string();
            scalar_size(value.len(), context)?;
            Ok(MetadataValue::Scalar(MetadataScalar::Number(value)))
        }
        serde_json::Value::Bool(value) => Ok(MetadataValue::Scalar(MetadataScalar::Bool(value))),
        serde_json::Value::Array(values)
            if values.iter().all(|value| {
                matches!(
                    value,
                    serde_json::Value::String(_)
                        | serde_json::Value::Number(_)
                        | serde_json::Value::Bool(_)
                )
            }) =>
        {
            if values.len() > MAX_METADATA_ARRAY_ELEMENTS {
                return Err(invalid_metadata(
                    context,
                    "metadata array has more than 1,024 elements",
                ));
            }
            let scalars = values
                .into_iter()
                .map(|value| match metadata_value(value, context)? {
                    MetadataValue::Scalar(value) => Ok(value),
                    _ => {
                        #[expect(
                            clippy::unreachable,
                            reason = "the scalar-array predicate was checked"
                        )]
                        {
                            unreachable!("the scalar-array predicate was checked")
                        }
                    }
                })
                .collect::<io::Result<Vec<_>>>()?;
            Ok(MetadataValue::Scalars(scalars.into_boxed_slice()))
        }
        value => {
            let bytes = serde_json::to_vec(&value).map_err(|error| {
                invalid_metadata(context, &format!("metadata serialization failed: {error}"))
            })?;
            if bytes.len() > MAX_OPAQUE_METADATA_BYTES {
                return Err(invalid_metadata(context, "opaque metadata exceeds 1 MiB"));
            }
            Ok(MetadataValue::Opaque(value))
        }
    }
}

fn scalar_size(bytes: usize, context: &str) -> io::Result<()> {
    if bytes > MAX_METADATA_SCALAR_BYTES {
        Err(invalid_metadata(context, "metadata scalar exceeds 64 KiB"))
    } else {
        Ok(())
    }
}

fn invalid_metadata(context: &str, message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{context}: {message}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorpusEvent {
    AnnotatedSentence {
        text: crate::analysis::AnnotatedText,
        active_labels: Box<[String]>,
        metadata: Metadata,
    },
    DivisionStart {
        source_ordinal: u64,
        source_id: Option<String>,
        kind: String,
        parent_source_ordinal: Option<u64>,
        metadata: Metadata,
    },
    DivisionEnd {
        source_ordinal: u64,
    },
    DivisionObservation {
        kind: String,
        observation: DivisionObservation,
    },
    DocumentStart {
        source_name: String,
        metadata: Metadata,
    },
    ParagraphStart {
        metadata: Metadata,
    },
    Heading {
        level: u8,
        text: String,
        classes: Box<[String]>,
    },
    Sentence {
        text: String,
        /// Canonical words supplied by a pretokenized format. Text readers
        /// leave this absent and analysis supplies the words later.
        words: Option<crate::token_match::BoundTokenSentence>,
        /// Sentence-local enhanced graph evidence supplied by a syntax-capable
        /// reader. `None` means the reader has no enhanced-graph capability;
        /// `Some(Unavailable)` means it can observe the graph but this sentence
        /// supplied no DEPS evidence.
        enhanced_graph: Option<super::conllu::EnhancedGraphObservation>,
        document_relations: Option<Box<super::document_relations::SentenceRelations>>,
        active_labels: Box<[String]>,
        /// Sentence fields are queried explicitly through `@sentence.KEY`.
        metadata: Metadata,
    },
    ParagraphEnd,
    DocumentEnd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedSentence {
    pub structure: Arc<StructuralContext>,
    pub id: SentenceId,
    pub document_id: DocumentId,
    pub document_sentence_ordinal: u64,
    pub text: String,
    pub annotations: Box<[crate::analysis::TextAnnotation]>,
    pub words: Option<crate::token_match::BoundTokenSentence>,
    /// Preserved reader capability and sentence-local enhanced graph evidence.
    /// Graph-capable prepared storage consumes it as the sentence sidecar
    /// observation; direct execution carries the same value with the words.
    pub enhanced_graph: Option<super::conllu::EnhancedGraphObservation>,
    pub document_relations: Option<Box<super::document_relations::SentenceRelations>>,
    pub active_labels: Box<[String]>,
    pub metadata: Metadata,
}

/// `Sentence` is far larger than its sibling variants and is not boxed.
///
/// `clippy::large_enum_variant` fires when the largest variant exceeds the
/// second largest by more than 200 bytes, and `AdmittedSentence` sat exactly
/// at that boundary once `BoundTokenSentence` gained character offsets — so
/// the next small field added anywhere inside it would fail the lint on a file
/// its author never touched. The lint's own remedy is boxing, which reaches
/// roughly nine production sites plus `lingrep-corpus`'s suites and a bench, and
/// buys one heap allocation per sentence on a path that moves an event per
/// sentence through the reader iterators. That cost has not been measured, so
/// the variant stays unboxed until it is. Allowed here rather than raising
/// `enum-variant-size-threshold` in `clippy.toml`, which would weaken the lint
/// for every other enum in the workspace to answer a fact about this one.
#[allow(
    clippy::large_enum_variant,
    reason = "moving the sentence inline beats one allocation per sentence on the streaming path"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmittedCorpusEvent {
    DocumentStart {
        id: DocumentId,
        source_name: String,
        metadata: Metadata,
    },
    DivisionStart(Arc<Division>),
    DivisionEnd {
        id: DivisionId,
    },
    DivisionObservation {
        document_id: DocumentId,
        kind: String,
        observation: DivisionObservation,
    },
    Sentence(AdmittedSentence),
    DocumentEnd {
        id: DocumentId,
    },
}

impl AdmittedCorpusEvent {
    #[must_use]
    pub const fn sentence(&self) -> Option<&AdmittedSentence> {
        match self {
            Self::Sentence(sentence) => Some(sentence),
            _ => None,
        }
    }
}

pub struct AdmittedCorpus<I> {
    events: I,
    next_document: u64,
    next_sentence: u64,
    document: Option<OpenDocument>,
    nesting: DivisionNesting,
    structure: ActiveStructure,
    next_division: u64,
    pending_events: VecDeque<AdmittedCorpusEvent>,
    finished: bool,
    scope: Option<Scoped>,
    /// The current document's outcome, recomputed once per `DocumentStart`.
    outcome: DocumentOutcome,
}

/// The document between its `DocumentStart` and `DocumentEnd`.
struct OpenDocument {
    id: DocumentId,
    next_sentence_ordinal: u64,
    paragraph: Option<DivisionId>,
}

/// Heading and reader-division nesting, replaced at each `DocumentStart`.
#[derive(Default)]
struct DivisionNesting {
    headings: Vec<(u8, DivisionId)>,
    reader_divisions: BTreeMap<u64, DivisionId>,
    last_reader_division: Option<u64>,
}

/// Open divisions and division observations, with the [`StructuralContext`]
/// they form memoized until either changes.
#[derive(Default)]
struct ActiveStructure {
    divisions: BTreeMap<DivisionId, (Arc<Division>, usize)>,
    observations: BTreeMap<String, DivisionObservation>,
    context: Option<Arc<StructuralContext>>,
}

impl ActiveStructure {
    fn start_document(&mut self) {
        self.observations.clear();
        self.context = None;
    }

    fn is_empty(&self) -> bool {
        self.divisions.is_empty()
    }

    fn division(&self, id: DivisionId) -> Option<&Arc<Division>> {
        self.divisions.get(&id).map(|(division, _)| division)
    }

    fn has_child(&self, id: DivisionId) -> bool {
        self.divisions
            .values()
            .any(|(division, _)| division.parent_id == Some(id))
    }

    /// Whether opening a division of `bytes` metadata exceeds the count or
    /// byte budget of the open divisions.
    fn exceeds_budget(&self, bytes: usize) -> bool {
        self.divisions.len() >= MAX_ACTIVE_DIVISIONS
            || self
                .divisions
                .values()
                .map(|(_, bytes)| bytes)
                .sum::<usize>()
                .saturating_add(bytes)
                > MAX_STRUCTURAL_CONTEXT_BYTES
    }

    /// Whether observing `kind` exceeds the budget of observed kinds.
    fn exceeds_kinds(&self, kind: &str) -> bool {
        self.observations.len() >= MAX_DIVISION_KINDS && !self.observations.contains_key(kind)
    }

    /// Records `kind` as observed unless it already has an observation.
    fn observe_kind(&mut self, kind: &str) {
        self.context = None;
        self.observations
            .entry(kind.to_owned())
            .or_insert(DivisionObservation::Observed);
    }

    fn observe(&mut self, kind: String, observation: DivisionObservation) {
        self.observations.insert(kind, observation);
        self.context = None;
    }

    fn open(&mut self, division: Arc<Division>, bytes: usize) {
        self.divisions.insert(division.id, (division, bytes));
        self.context = None;
    }

    fn close(&mut self, id: DivisionId) -> Option<Arc<Division>> {
        let (division, _) = self.divisions.remove(&id)?;
        self.context = None;
        Some(division)
    }

    fn context(&mut self) -> Arc<StructuralContext> {
        Arc::clone(self.context.get_or_insert_with(|| {
            Arc::new(StructuralContext {
                observations: self.observations.clone(),
                divisions: self
                    .divisions
                    .values()
                    .map(|(division, _)| Arc::clone(division))
                    .collect(),
            })
        }))
    }
}

struct Scoped {
    clause: ScopeClause,
    counts: ScopeCounts,
    /// The current document's metadata, retained **only** while its outcome is
    /// [`DocumentOutcome::RequiresSentences`]. A metadata-only clause therefore
    /// never clones a document's frontmatter, which is the common case and the
    /// one every run took before section scope existed.
    document_metadata: Metadata,
}

impl<I> AdmittedCorpus<I> {
    #[must_use]
    pub fn new(events: I) -> Self {
        Self {
            events,
            next_document: 0,
            next_sentence: 0,
            document: None,
            nesting: DivisionNesting::default(),
            structure: ActiveStructure::default(),
            next_division: 0,
            pending_events: VecDeque::new(),
            finished: false,
            scope: None,
            outcome: DocumentOutcome::Decided(Verdict::Admitted),
        }
    }

    /// Restricts the stream to documents the clause admits.
    #[must_use]
    pub fn with_scope(mut self, clause: ScopeClause) -> Self {
        self.scope = Some(Scoped {
            clause,
            counts: ScopeCounts::default(),
            document_metadata: Metadata::default(),
        });
        self
    }

    pub fn events_mut(&mut self) -> &mut I {
        &mut self.events
    }

    /// Returns the underlying stream and counts observed through the last read.
    pub fn into_parts(self) -> (I, ScopeCounts) {
        (
            self.events,
            self.scope
                .map_or_else(ScopeCounts::default, |scope| scope.counts),
        )
    }

    fn invalid(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    fn take(counter: &mut u64, name: &'static str) -> io::Result<u64> {
        let value = *counter;
        *counter = counter.checked_add(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, format!("{name} overflow"))
        })?;
        Ok(value)
    }
}

impl<I> Iterator for AdmittedCorpus<I>
where
    I: Iterator<Item = io::Result<CorpusEvent>>,
{
    type Item = io::Result<AdmittedCorpusEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.pending_events.pop_front() {
                return Some(Ok(event));
            }
            let Some(event) = self.events.next() else {
                if self.finished {
                    return None;
                }
                self.finished = true;
                if self.document.is_some() || !self.structure.is_empty() {
                    return Some(Err(Self::invalid(
                        "corpus event stream ended with open structure",
                    )));
                }
                return None;
            };
            let event = match event {
                Ok(event) => event,
                Err(error) => return Some(Err(error)),
            };
            let admitted = match self.admit(event) {
                Ok(Some(event)) => event,
                Ok(None) => continue,
                Err(error) => return Some(Err(error)),
            };
            return Some(Ok(admitted));
        }
    }
}

impl<I> AdmittedCorpus<I> {
    fn open_division(
        &mut self,
        kind: String,
        parent_id: Option<DivisionId>,
        metadata: Metadata,
        source_id: Option<String>,
    ) -> io::Result<Arc<Division>> {
        super::divisions::validate_kind(&kind)?;
        if source_id
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.len() > 256)
        {
            return Err(Self::invalid("division source ID must contain 1–256 bytes"));
        }
        let document_id = self
            .document
            .as_ref()
            .ok_or_else(|| Self::invalid("division outside document"))?
            .id;
        let bytes = super::divisions::validate_metadata(&metadata)?;
        if self.structure.exceeds_budget(bytes) {
            return Err(Self::invalid(
                "active structural context exceeds count or byte budget",
            ));
        }
        let mut parent = parent_id;
        let mut depth = 0;
        while let Some(id) = parent {
            let division = self
                .structure
                .division(id)
                .ok_or_else(|| Self::invalid("division parent is not open"))?;
            depth += 1;
            if depth >= MAX_DIVISION_DEPTH {
                return Err(Self::invalid("division nesting exceeds 64 levels"));
            }
            parent = division.parent_id;
        }
        if self.structure.exceeds_kinds(&kind) {
            return Err(Self::invalid("too many observed division kinds"));
        }
        self.structure.observe_kind(&kind);
        let division = Arc::new(Division {
            source_id,
            id: DivisionId(Self::take(&mut self.next_division, "division ID")?),
            document_id,
            kind,
            parent_id,
            metadata,
        });
        self.structure.open(Arc::clone(&division), bytes);
        Ok(division)
    }

    fn close_division(&mut self, id: DivisionId) -> io::Result<()> {
        if self.structure.has_child(id) {
            return Err(Self::invalid("division closed before its child"));
        }
        self.structure
            .close(id)
            .ok_or_else(|| Self::invalid("division closed twice"))?;
        self.pending_events
            .push_back(AdmittedCorpusEvent::DivisionEnd { id });
        Ok(())
    }

    fn admit(&mut self, event: CorpusEvent) -> io::Result<Option<AdmittedCorpusEvent>> {
        let (event, annotations) = match event {
            CorpusEvent::AnnotatedSentence {
                text,
                active_labels,
                metadata,
            } => {
                let (text, annotations) = text.into_parts();
                (
                    CorpusEvent::Sentence {
                        text,
                        words: None,
                        document_relations: None,
                        enhanced_graph: None,
                        active_labels,
                        metadata,
                    },
                    annotations,
                )
            }
            other => (
                other,
                Box::new([]) as Box<[crate::analysis::TextAnnotation]>,
            ),
        };
        match event {
            CorpusEvent::AnnotatedSentence { .. } => Err(Self::invalid(
                "annotated sentence was not normalized at admission",
            )),
            CorpusEvent::DocumentStart {
                source_name,
                metadata,
            } => {
                if self.document.is_some() || !self.structure.is_empty() {
                    return Err(Self::invalid(
                        "document started while another structure is open",
                    ));
                }
                let id = DocumentId::new(Self::take(&mut self.next_document, "document ID")?);
                self.document = Some(OpenDocument {
                    id,
                    next_sentence_ordinal: 0,
                    paragraph: None,
                });
                self.nesting = DivisionNesting::default();
                self.structure.start_document();
                if let Some(scoped) = &mut self.scope {
                    self.outcome = scoped.clause.evaluate_document(&metadata);
                    // A document that reaches sentence evaluation is admitted
                    // at document grain: it was *in scope*, whether or not any
                    // of its sentences turn out to be. The two grains can
                    // diverge, and the report records each grain separately.
                    scoped.counts.record_document(match self.outcome {
                        DocumentOutcome::Decided(verdict) => verdict,
                        DocumentOutcome::RequiresSentences => Verdict::Admitted,
                    })?;
                    scoped.document_metadata =
                        if matches!(self.outcome, DocumentOutcome::RequiresSentences) {
                            metadata.clone()
                        } else {
                            Metadata::default()
                        };
                }
                Ok(Some(AdmittedCorpusEvent::DocumentStart {
                    id,
                    source_name,
                    metadata,
                }))
            }
            CorpusEvent::ParagraphStart { metadata } => {
                match &self.document {
                    None => return Err(Self::invalid("paragraph started outside a document")),
                    Some(document) if document.paragraph.is_some() => {
                        return Err(Self::invalid(
                            "paragraph started while another paragraph is open",
                        ));
                    }
                    Some(_) => {}
                }
                let division = self.open_division("paragraph".into(), None, metadata, None)?;
                if let Some(document) = &mut self.document {
                    document.paragraph = Some(division.id);
                }
                Ok(Some(AdmittedCorpusEvent::DivisionStart(division)))
            }
            CorpusEvent::Heading {
                level,
                text,
                classes,
            } => {
                if !(1..=6).contains(&level) {
                    return Err(Self::invalid("heading level is outside 1..=6"));
                }
                while self
                    .nesting
                    .headings
                    .last()
                    .is_some_and(|(open_level, _)| *open_level >= level)
                {
                    if let Some((_, id)) = self.nesting.headings.pop() {
                        self.close_division(id)?;
                    }
                }
                let parent = self.nesting.headings.last().map(|(_, id)| *id);
                let metadata = metadata_from_json(
                    serde_json::json!({"title":text,"level":level,"classes":classes}),
                    "heading",
                )?;
                let division = self.open_division("section".into(), parent, metadata, None)?;
                self.nesting.headings.push((level, division.id));
                self.pending_events
                    .push_back(AdmittedCorpusEvent::DivisionStart(division));
                Ok(None)
            }
            CorpusEvent::DivisionObservation { kind, observation } => {
                observation.validate()?;
                super::divisions::validate_kind(&kind)?;
                let document_id = self
                    .document
                    .as_ref()
                    .ok_or_else(|| Self::invalid("structural observation outside document"))?
                    .id;
                if self.structure.exceeds_kinds(&kind) {
                    return Err(Self::invalid("too many observed division kinds"));
                }
                self.structure.observe(kind.clone(), observation.clone());
                Ok(Some(AdmittedCorpusEvent::DivisionObservation {
                    document_id,
                    kind,
                    observation,
                }))
            }
            CorpusEvent::DivisionStart {
                source_ordinal,
                source_id,
                kind,
                parent_source_ordinal,
                metadata,
            } => {
                if self
                    .nesting
                    .last_reader_division
                    .is_some_and(|last| source_ordinal <= last)
                {
                    return Err(Self::invalid(
                        "division source IDs must increase in opening order",
                    ));
                }
                self.nesting.last_reader_division = Some(source_ordinal);
                let parent_id = parent_source_ordinal
                    .map(|id| {
                        self.nesting
                            .reader_divisions
                            .get(&id)
                            .copied()
                            .ok_or_else(|| {
                                Self::invalid("division parent must be open in the same document")
                            })
                    })
                    .transpose()?;
                let division = self.open_division(kind, parent_id, metadata, source_id)?;
                self.nesting
                    .reader_divisions
                    .insert(source_ordinal, division.id);
                Ok(Some(AdmittedCorpusEvent::DivisionStart(division)))
            }
            CorpusEvent::DivisionEnd { source_ordinal } => {
                let id = self
                    .nesting
                    .reader_divisions
                    .remove(&source_ordinal)
                    .ok_or_else(|| Self::invalid("division close has no open identity"))?;
                self.close_division(id)?;
                Ok(None)
            }
            CorpusEvent::Sentence {
                text,
                words,
                enhanced_graph,
                document_relations,
                active_labels,
                metadata,
            } => {
                let Some(document) = &self.document else {
                    return Err(Self::invalid("sentence emitted outside a document"));
                };
                let (document_id, document_ordinal) = (document.id, document.next_sentence_ordinal);
                if text.trim().is_empty() {
                    return Ok(None);
                }
                let label_bytes = active_labels
                    .iter()
                    .map(|label| label.len() + std::mem::size_of::<String>())
                    .fold(0usize, usize::saturating_add);
                if label_bytes > MAX_STRUCTURAL_CONTEXT_BYTES {
                    return Err(Self::invalid(
                        "active section labels exceed their byte budget",
                    ));
                }
                let structure = self.structure.context();
                let next_ordinal = document_ordinal
                    .checked_add(1)
                    .ok_or_else(|| Self::invalid("document sentence ordinal overflow"))?;
                if let Some(document) = &mut self.document {
                    document.next_sentence_ordinal = next_ordinal;
                }
                if let Some(scoped) = &mut self.scope {
                    if self.outcome == DocumentOutcome::RequiresSentences {
                        scoped
                            .clause
                            .validate_structure(&structure)
                            .map_err(|message| {
                                io::Error::new(io::ErrorKind::InvalidData, message)
                            })?;
                    }
                    let verdict = match self.outcome {
                        DocumentOutcome::Decided(verdict) => verdict,
                        DocumentOutcome::RequiresSentences => scoped.clause.evaluate_sentence(
                            &scoped.document_metadata,
                            &metadata,
                            &*active_labels,
                            &structure,
                        ),
                    };
                    scoped.counts.record_sentence(verdict)?;
                    if let Verdict::Excluded(_) = verdict {
                        return Ok(None);
                    }
                }
                let id = SentenceId::new(Self::take(&mut self.next_sentence, "sentence ID")?);
                Ok(Some(AdmittedCorpusEvent::Sentence(AdmittedSentence {
                    structure,
                    id,
                    document_id,
                    document_sentence_ordinal: document_ordinal,
                    text,
                    annotations,
                    words,
                    enhanced_graph,
                    document_relations,
                    active_labels,
                    metadata,
                })))
            }
            CorpusEvent::ParagraphEnd => {
                let id = self
                    .document
                    .as_mut()
                    .and_then(|document| document.paragraph.take())
                    .ok_or_else(|| Self::invalid("paragraph ended without an open paragraph"))?;
                self.close_division(id)?;
                Ok(None)
            }
            CorpusEvent::DocumentEnd => {
                if self
                    .document
                    .as_ref()
                    .is_some_and(|document| document.paragraph.is_some())
                {
                    return Err(Self::invalid("document ended with an open paragraph"));
                }
                let Some(OpenDocument { id, .. }) = self.document.take() else {
                    return Err(Self::invalid("document ended without an open document"));
                };
                while let Some((_, division_id)) = self.nesting.headings.pop() {
                    self.close_division(division_id)?;
                }
                if !self.structure.is_empty() {
                    return Err(Self::invalid("document ended with open divisions"));
                }
                self.pending_events
                    .push_back(AdmittedCorpusEvent::DocumentEnd { id });
                Ok(None)
            }
        }
    }
}

pub fn sentence_texts<I>(events: I) -> impl Iterator<Item = io::Result<String>>
where
    I: Iterator<Item = io::Result<AdmittedCorpusEvent>>,
{
    events.filter_map(|event| match event {
        Ok(AdmittedCorpusEvent::Sentence(sentence)) => Some(Ok(sentence.text)),
        Ok(_) => None,
        Err(error) => Some(Err(error)),
    })
}
