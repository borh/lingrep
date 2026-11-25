use std::borrow::Cow;
use std::collections::BTreeMap;

use compact_str::CompactString;
use lingrep_core::token_match::{
    AttributeKey, AttributeKind, AttributeValueRef, TokenAttributeIndex, TokenInfo, TokenSchema,
    TokenSequence,
};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error as _, MapAccess, Visitor},
    ser::SerializeMap,
};

pub const SCHEMA: &str = "lingrep.query/v2";

crate::define_protocol_envelope!(
    pub struct QueryEnvelope(QueryEvent),
    schema = SCHEMA,
    error = "wrong query schema",
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum QueryEvent {
    Run(Box<QueryRun>),
    Definition(DefinitionData),
    Match(MatchData),
    Summary(SummaryData),
    Document(DocumentData),
    Section(SectionData),
    MetadataValue(MetadataValueData),
    Complete(QueryComplete),
}

impl QueryEvent {
    pub const fn is_complete(&self) -> bool {
        matches!(self, Self::Complete(_))
    }
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Run(_) => "run",
            Self::Definition(_) => "definition",
            Self::Match(_) => "match",
            Self::Summary(_) => "summary",
            Self::Document(_) => "document",
            Self::Section(_) => "section",
            Self::MetadataValue(_) => "metadata_value",
            Self::Complete(_) => "complete",
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum QueryMode {
    #[default]
    Matches,
    Summarize,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    #[default]
    Full,
    Prefix,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Termination {
    #[default]
    Eof,
    ResultLimit,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MatchOrder {
    #[default]
    CorpusSentenceStartEndPatternCapturesGraphBindingsTerm,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SpanConvention {
    #[default]
    HalfOpenToken,
}

/// Corpus information available when a run starts. Direct scans
/// have no durable identity yet; stdin has only its run-local stream identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "corpus_kind", rename_all = "snake_case")]
pub enum RunCorpus {
    Prepared {
        source_identity: String,
        analysis_identity: String,
    },
    Direct {
        state: DirectRunState,
    },
    Stdin {
        stream_id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirectRunState {
    Pending,
}

/// Corpus information available when a stream completes. This is separate
/// from `RunCorpus` so impossible availability combinations are unrepresentable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "corpus_kind", rename_all = "snake_case")]
pub enum CompleteCorpus {
    Prepared {
        source_identity: String,
        analysis_identity: String,
    },
    Direct {
        #[serde(flatten)]
        completion: DirectCompletion,
    },
    Stdin {
        stream_id: String,
        observed_content_digest: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DirectCompletion {
    Known {
        source_identity: String,
        analysis_identity: String,
    },
    PrefixUnavailable,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ExecutionLimits {
    pub max_sentence_bytes: u64,
    pub max_stage_sentences: u64,
    pub max_stage_input_bytes: u64,
    pub max_tokenized_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TemporaryStorageLimits {
    pub max_temp_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TraversalLimits {
    pub max_depth: u64,
    pub max_source_entries: u64,
    pub max_directory_entries: u64,
    pub max_documents: u64,
    pub max_index_bytes: u64,
}

impl From<&lingrep_core::corpus::TraversalLimits> for TraversalLimits {
    fn from(limits: &lingrep_core::corpus::TraversalLimits) -> Self {
        Self {
            max_depth: limits.max_depth as u64,
            max_source_entries: limits.max_source_entries,
            max_directory_entries: limits.max_directory_entries as u64,
            max_documents: limits.max_documents,
            max_index_bytes: limits.max_index_bytes as u64,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct InventoryStats {
    pub documents: u64,
    pub distinct_targets: u64,
    pub alias_documents: u64,
    pub max_target_multiplicity: u64,
    pub external_targets: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SchemaField {
    pub key: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AnalyzerRun {
    pub family: String,
    pub profile: String,
    pub segmentation: String,
    pub normalization: String,
    pub trust: String,
    pub language_policy: String,
    pub boundary_policy: String,
    pub semantic_identity: String,
    pub schema: Vec<SchemaField>,
}

impl AnalyzerRun {
    pub fn new(record: &lingrep_corpus::AnalyzerRecord, trust: &str, schema: &TokenSchema) -> Self {
        Self {
            family: record.family.clone(),
            profile: record.profile.clone(),
            segmentation: record.segmentation.clone(),
            normalization: record.normalization.clone(),
            trust: trust.to_owned(),
            language_policy: record.language_policy.clone(),
            boundary_policy: record.boundary_policy.clone(),
            semantic_identity: record.semantic_identity.clone(),
            schema: schema
                .attributes()
                .iter()
                .map(|attribute| SchemaField {
                    key: attribute.key().as_str().to_owned(),
                    kind: match attribute.kind() {
                        AttributeKind::Scalar => "scalar",
                        AttributeKind::StringSet => "string_set",
                    }
                    .to_owned(),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WordVectorsReport {
    pub path: String,
    /// The BLAKE3 digest of the file, as lowercase hex.
    pub blake3: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<lingrep_corpus::word_vectors::VectorProvenance>,
    /// The catalog's distinct `near` tests, in first-appearance order.
    pub near: Vec<NearReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NearReport {
    pub word: String,
    /// The minimum cosine similarity, as a decimal.
    pub threshold: String,
    /// How many values the test was resolved to; `ling neighbors` lists them.
    pub value_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct QueryRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern_metadata: Option<PatternMetadataRequest>,
    /// Result reuse requires this revision as well as the catalog and analysis identities.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub matcher_semantics_identity: String,
    pub run_id: String,
    pub mode: QueryMode,
    pub catalog_fingerprint: String,
    pub definition_count: u64,
    pub analyzer: AnalyzerRun,
    #[serde(flatten)]
    pub corpus: RunCorpus,
    pub dictionary_identity: String,
    pub reader_identity: String,
    pub token_schema_identity: String,
    /// The token attributes this run publishes, sorted by schema key.
    ///
    /// A consumer reading a file later distinguishes "this run did not publish
    /// `kana`" from "these tokens had no `kana`" by this list and nothing else.
    pub published_attributes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub published_source_metadata: Vec<String>,
    pub ordering: MatchOrder,
    pub span_convention: SpanConvention,
    /// Whether this run publishes character offsets.
    ///
    /// The `published_attributes` distinction one level up: a consumer reading
    /// a file later tells "this run never had offsets" from "this record's
    /// sentence withdrew them" by this flag and `counters.offsets_omitted`, and
    /// by nothing else. Offsets address normalized analysis text; words sharing
    /// a surface token carry the enclosing surface range.
    pub char_offsets: bool,
    pub requested_context: u64,
    pub requested_limit: Option<u64>,
    pub requested_top: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_span: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sentence_exclusions: Option<SentenceExclusionsReport>,
    pub execution_limits: ExecutionLimits,
    pub temporary_storage_limits: TemporaryStorageLimits,
    pub traversal_limits: TraversalLimits,
    pub inventory: Option<InventoryStats>,
    pub worker_count: u64,
    /// Present only on a sampled run, so an unsampled run stays
    /// byte-identical under `lingrep.query/v2` — the same rule
    /// [`ScopeReport`] follows.
    ///
    /// Every count a sampled run publishes is a count over the sample. A
    /// consumer that cannot see this field cannot tell an estimate from a
    /// census, which is why the declaration travels with the results rather
    /// than in whatever invoked them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<SampleReport>,
    /// Present for `--overlaps keep` or `--overlaps longest`, even when the
    /// selected setting leaves the catalog's policy unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlaps: Option<OverlapsReport>,
    /// Present only when the catalog has `near` tests; reproducing the run
    /// requires a word-vector file with this digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word_vectors: Option<WordVectorsReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SentenceExclusionsReport {
    pub file_digest: String,
    pub listed_sentences: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OverlapsReport {
    /// The policy block ran without its `resolve` statements.
    Keep,
    /// Append `resolve patterns rank: [longest, start, end, pattern]` only
    /// when the block declares no `resolve`; otherwise run it unchanged.
    Longest,
}

impl OverlapsReport {
    /// The report of a run's overlap mode; `None` for the catalog's policy as written.
    #[must_use]
    pub const fn of(overlaps: lingrep_core::fsm::policy_program::Overlaps) -> Option<Self> {
        use lingrep_core::fsm::policy_program::Overlaps;
        match overlaps {
            Overlaps::Catalog => None,
            Overlaps::Keep => Some(Self::Keep),
            Overlaps::Longest => Some(Self::Longest),
        }
    }
}

/// Counts describe the selected sample; token-block draws also identify their physical layout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "unit", rename_all = "snake_case")]
pub enum SampleReport {
    Sentence {
        rate_per_million: u64,
        seed: u64,
    },
    TokenBlock {
        rate_per_million: u64,
        seed: u64,
        token_component_blake3: String,
    },
}

impl SampleReport {
    #[must_use]
    pub const fn of(sample: lingrep_core::execution::CorpusSample) -> Self {
        Self::Sentence {
            rate_per_million: sample.rate_per_million() as u64,
            seed: sample.seed(),
        }
    }

    #[must_use]
    pub fn token_block(
        sample: lingrep_core::execution::CorpusSample,
        token_component_blake3: String,
    ) -> Self {
        Self::TokenBlock {
            rate_per_million: sample.rate_per_million() as u64,
            seed: sample.seed(),
            token_component_blake3,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SourceSpan {
    pub start: u64,
    pub end: u64,
}

/// A half-open range of Unicode code points within the sentence's own text.
///
/// Distinct from [`SourceSpan`], which carries half-open token ordinals on a
/// match and `.lx` byte offsets on a definition. The struct name carries the
/// unit (`CharSpan`), and origin is declared on the `run` record beside
/// `span_convention`.
///
/// Code points rather than UTF-8 bytes because every consumer this exists for
/// counts characters. On an all-BMP corpus the two are indistinguishable from
/// UTF-16 units as well, which is why the conversion is pinned by a non-BMP
/// fixture rather than a Japanese one.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct CharSpan {
    pub start: u64,
    pub end: u64,
}

impl From<lingrep_core::token_match::CharSpan> for CharSpan {
    fn from(span: lingrep_core::token_match::CharSpan) -> Self {
        Self {
            start: u64::from(span.start),
            end: u64::from(span.end),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DefinitionData {
    pub name: String,
    pub catalog_ordinal: u64,
    pub body: DefinitionBody,
    pub metadata: serde_json::Value,
    pub source_file: String,
    pub source_span: SourceSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DefinitionBody {
    Pattern { expression: String },
    Lexicon { by: Vec<String>, member_count: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TokenEvidence {
    pub index: u64,
    pub attributes: TokenAttributes,
}

/// The token attributes a run publishes.
///
/// One value carries both obligations: it is what the `run` record declares in
/// `published_attributes`, and it is what publication filters each token by. A
/// single value is the point — two independently computed "what this run
/// publishes" sets that drifted apart would produce records the declaration
/// cannot explain.
///
/// It is also what keeps direct and prepared runs publishing **equal**
/// evidence. A prepared run's tokens already carry only the projection, so the
/// filter is a no-op; a direct run tokenizes everything, so the filter is what
/// narrows it to the same set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedProjection {
    attributes: Vec<AttributeKey>,
    names: Vec<String>,
}

impl PublishedProjection {
    /// Builds from the attributes a run projects, in any order.
    #[must_use]
    pub fn new<K>(attributes: &[K]) -> Self
    where
        K: Clone + Into<AttributeKey>,
    {
        let mut attributes: Vec<_> = attributes.iter().cloned().map(Into::into).collect();
        attributes.sort();
        attributes.dedup();
        let mut names: Vec<String> = attributes
            .iter()
            .map(|attribute| attribute.as_str().to_owned())
            .collect();
        names.sort();
        Self { attributes, names }
    }

    /// Every attribute, for a run that projects nothing away.
    #[must_use]
    pub fn everything() -> Self {
        Self::new(&TokenAttributeIndex::ALL)
    }

    /// The published attribute names, sorted by schema key.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    #[must_use]
    pub fn attributes(&self) -> &[AttributeKey] {
        &self.attributes
    }
}

/// A token's attribute value in the query wire protocol.
///
/// Uses [`CompactString`] so short scalar values and string-set elements fit
/// inline without heap allocations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ProtocolAttributeValue {
    Scalar(#[schemars(with = "String")] CompactString),
    StringSet(#[schemars(with = "Vec<String>")] Vec<CompactString>),
}

/// A token's attributes, in the exact JSON object shape a
/// `BTreeMap<String, ProtocolAttributeValue>` produces.
///
/// Entries are stored as a single sorted `Vec<(CompactString, ProtocolAttributeValue)>`
/// rather than a `BTreeMap` of heap `String`s, so publishing a token does one
/// contiguous allocation and keeps short attribute keys and values inline.
/// Construction from a [`PublishedProjection`] inherits its already-sorted key
/// order without re-sorting per token.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TokenAttributes(Vec<(CompactString, ProtocolAttributeValue)>);

impl Serialize for TokenAttributes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key.as_str(), value)?;
        }
        map.end()
    }
}

impl schemars::JsonSchema for TokenAttributes {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("TokenAttributes")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed(concat!(module_path!(), "::TokenAttributes"))
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <BTreeMap<String, ProtocolAttributeValue> as schemars::JsonSchema>::json_schema(generator)
    }
}

impl<'de> Deserialize<'de> for TokenAttributes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TokenAttributesVisitor;

        impl<'de> Visitor<'de> for TokenAttributesVisitor {
            type Value = TokenAttributes;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a map of token attributes")
            }

            fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut entries: Vec<(CompactString, ProtocolAttributeValue)> =
                    Vec::with_capacity(access.size_hint().unwrap_or(0).min(64));
                let mut sorted_unique = true;
                while let Some((key, value)) =
                    access.next_entry::<CompactString, ProtocolAttributeValue>()?
                {
                    AttributeKey::new(key.as_str())
                        .map_err(|_| M::Error::custom("invalid token attribute key"))?;
                    if let Some((prev_key, _)) = entries.last()
                        && prev_key.as_str() >= key.as_str()
                    {
                        sorted_unique = false;
                    }
                    entries.push((key, value));
                }
                if !sorted_unique {
                    // Preserve last-value-wins semantics matching BTreeMap::deserialize.
                    entries.reverse();
                    entries.sort_by(|left, right| left.0.cmp(&right.0));
                    entries.dedup_by(|later, earlier| later.0 == earlier.0);
                }
                Ok(TokenAttributes(entries))
            }
        }

        deserializer.deserialize_map(TokenAttributesVisitor)
    }
}

impl TokenAttributes {
    /// Collects the attributes a token carries, in key order.
    #[must_use]
    pub fn from_token(token: &TokenInfo) -> Self {
        Self::from_token_projected(token, &PublishedProjection::everything())
    }

    /// Collects the attributes a token carries **and** the run publishes, in
    /// key order.
    ///
    /// Neither filter implies the other. A prepared run's token carries only
    /// the projection, so `projection` admits everything present; a direct
    /// run's token carries the whole schema, so `projection` narrows it.
    /// Applying the same projection to both makes their published evidence
    /// equal.
    #[must_use]
    pub fn from_token_projected(token: &TokenInfo, projection: &PublishedProjection) -> Self {
        Self::from_sequence_projected(std::slice::from_ref(token), 0, projection)
    }

    #[must_use]
    pub fn from_sequence_projected(
        tokens: &(impl TokenSequence + ?Sized),
        index: usize,
        projection: &PublishedProjection,
    ) -> Self {
        let attributes = projection.attributes();
        let mut entries = Vec::with_capacity(attributes.len());
        for key in attributes {
            if let Some(value) = tokens.value_key(index, key) {
                let value = match value {
                    AttributeValueRef::Scalar(value) => {
                        ProtocolAttributeValue::Scalar(CompactString::new(value))
                    }
                    AttributeValueRef::StringSet(values) => {
                        ProtocolAttributeValue::StringSet(values.to_vec())
                    }
                };
                entries.push((CompactString::new(key.as_str()), value));
            }
        }
        Self(entries)
    }

    /// Builds from explicit pairs, for tests and non-token callers.
    ///
    /// Sorts, because a caller's order is not the schema's.
    #[must_use]
    pub fn from_pairs<I, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (&'static str, V)>,
        V: Into<CompactString>,
    {
        let mut entries: Vec<(CompactString, ProtocolAttributeValue)> = pairs
            .into_iter()
            .map(|(key, value)| {
                (
                    CompactString::new(key),
                    ProtocolAttributeValue::Scalar(value.into()),
                )
            })
            .collect();
        entries.reverse();
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        entries.dedup_by(|later, earlier| later.0 == earlier.0);
        Self(entries)
    }

    /// The attributes, in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ProtocolAttributeValue)> {
        self.0.iter().map(|(key, value)| (key.as_str(), value))
    }

    /// The value for a schema key, if the token carries it.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        let idx = self
            .0
            .binary_search_by(|(entry_key, _)| entry_key.as_str().cmp(key))
            .ok()?;
        match &self.0[idx].1 {
            ProtocolAttributeValue::Scalar(value) => Some(value.as_str()),
            ProtocolAttributeValue::StringSet(_) => None,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Capture {
    pub name: String,
    pub hygienic_path: String,
    pub span: SourceSpan,
    /// This capture's code-point span in the sentence text.
    ///
    /// Per capture and not only per record because that is the granularity a
    /// standoff consumer addresses: a collocation's noun, particle and verb are
    /// three separate spans of the same record, and a record-level span alone
    /// cannot express them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_span: Option<CharSpan>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "node_kind", rename_all = "snake_case")]
pub enum GraphNodeId {
    Word { token_index: u64 },
    Empty { boundary: u64, subindex: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphNodeAttribute {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "binding_kind", rename_all = "snake_case")]
pub enum GraphBinding {
    Measure {
        name: String,
        value: Option<serde_json::Number>,
        status: String,
    },
    Count {
        name: String,
        value: Option<usize>,
    },
    Node {
        name: String,
        node: GraphNodeId,
        attributes: Vec<GraphNodeAttribute>,
    },
    Edge {
        name: String,
        head: GraphNodeId,
        dependent: GraphNodeId,
        relation: String,
    },
}

impl From<lingrep_core::corpus::conllu::EnhancedNodeId> for GraphNodeId {
    fn from(node: lingrep_core::corpus::conllu::EnhancedNodeId) -> Self {
        use lingrep_core::corpus::conllu::EnhancedNodeId;
        match node {
            EnhancedNodeId::Word { token_index } => Self::Word {
                token_index: token_index as u64,
            },
            EnhancedNodeId::Empty { boundary, subindex } => Self::Empty {
                boundary: boundary as u64,
                subindex: subindex as u64,
            },
        }
    }
}

impl GraphBinding {
    /// The wire form of `binding`, keeping the node attributes for which
    /// `published` holds.
    #[must_use]
    pub fn new(
        binding: &lingrep_core::fsm::GraphBinding,
        published: impl Fn(
            lingrep_core::corpus::conllu::EnhancedNodeId,
            &lingrep_core::fsm::GraphNodeAttribute,
        ) -> bool,
    ) -> Self {
        use lingrep_core::fsm::GraphBinding as Bound;
        match binding {
            Bound::Measure { name, value } => Self::Measure {
                name: name.to_string(),
                value: value.number().and_then(serde_json::Number::from_f64),
                status: value.status().into(),
            },
            Bound::Count { name, value } => Self::Count {
                name: name.to_string(),
                value: *value,
            },
            Bound::Node {
                name,
                node,
                attributes,
            } => Self::Node {
                name: name.to_string(),
                node: GraphNodeId::from(*node),
                attributes: attributes
                    .iter()
                    .filter(|attribute| published(*node, attribute))
                    .map(|attribute| GraphNodeAttribute {
                        name: attribute.name.pattern_key().to_owned(),
                        value: attribute.value.to_string(),
                    })
                    .collect(),
            },
            Bound::Edge {
                name,
                head,
                dependent,
                relation,
            } => Self::Edge {
                name: name.to_string(),
                head: GraphNodeId::from(*head),
                dependent: GraphNodeId::from(*dependent),
                relation: relation.to_string(),
            },
        }
    }
}

/// One typed field of a record's ordered projected key.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProtocolKeyField {
    Scalar { name: String, value: String },
    List { name: String, values: Vec<String> },
}

/// One derived per-instance annotation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TagField {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MatchData {
    pub sequence: u64,
    pub pattern: String,
    pub span: SourceSpan,
    /// Sentence-local annotation IDs enclosing the complete published match.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub span_ids: Vec<u64>,
    /// Sentence-local annotation IDs with exactly the published boundaries, grouped by layer.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub whole_span_ids: BTreeMap<String, Vec<u64>>,
    /// The published span's code-point range in the sentence text.
    ///
    /// Absent when the run cannot supply offsets at all — see the `run`
    /// record's `char_offsets` declaration — and when this record's sentence
    /// withdrew them, which `counters.offsets_omitted` counts. The two are
    /// different facts and a consumer distinguishes them by those two fields.
    ///
    /// It tracks whatever span the record publishes, so a `detach`, a
    /// `drop_edge` or a `truncate_before` moves it: offsets are a projection of
    /// the span, not an independent record of where the match once was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_span: Option<CharSpan>,
    /// The record's captures — **whose meaning depends on the publication
    /// mode**.
    ///
    /// By default these are the *post-rewrite survivors*: a `policy` block's
    /// `detach`, and the `drop_edge` and `truncate_before` transforms, all
    /// rewrite the published span, and a capture that leaves it is dropped,
    /// never clamped. A capture present in the raw match can therefore
    /// be absent here.
    /// Under `--raw-matches` these are the raw match's captures verbatim.
    ///
    /// A consumer that reads a default run's captures as raw match coordinates
    /// will mis-parse transformed records. Raw captures are obtained by asking
    /// for the raw stream; `counters.captures_dropped` is what makes the
    /// difference countable rather than silent.
    pub captures: Vec<Capture>,
    /// Named enhanced graph assignments in canonical binding-kind/name order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graph_bindings: Vec<GraphBinding>,
    /// Distinct joint assignments for this match, in raw sentence token coordinates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(schema_with = "interpretations_schema")]
    pub interpretations: Vec<lingrep_core::fsm::Interpretation>,
    pub corpus_sentence_ordinal: u64,
    pub source_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "source_metadata_schema")]
    pub source_metadata: Option<std::sync::Arc<serde_json::Map<String, serde_json::Value>>>,
    pub document_ordinal: u64,
    pub document_sentence_ordinal: u64,
    pub surface: String,
    pub tokens: Vec<TokenEvidence>,
    pub left_context: Option<Vec<TokenEvidence>>,
    pub right_context: Option<Vec<TokenEvidence>>,
    /// The rendered unit, present only when the pattern's transform ran a
    /// `join`. Distinct from `surface`, which stays the published span's
    /// own text: a substitution changes the unit and not the span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// The projected key, in declared order.
    ///
    /// Absent both when the pattern declares no `key:` and when it declares one
    /// this record could not satisfy — the second is counted in
    /// `counters.records_unkeyed`. Absence is never published as an empty
    /// value, which would silently co-group unrelated records downstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Vec<ProtocolKeyField>>,
    /// Authored lexicon member and the projections that recognized it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lexical: Option<LexicalMatchData>,
    /// Derived annotations, in catalog order. A tag whose source was
    /// absent is omitted rather than emitted empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<TagField>,
    /// The sentence and the words the match rests on, present only under
    /// `matches --evidence`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<MatchEvidence>,
}

/// The words a match's relation judgment rests on, readable without the
/// sentence's full token stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MatchEvidence {
    /// Sentence annotations indexed by a match's span IDs and each span's governor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<EvidenceSpan>,
    /// The whole sentence's token spellings, joined with the same spacing as `surface`.
    pub sentence: String,
    /// The span's words, every captured word, and every word a graph binding
    /// names, in sentence order. A graph-bound word outside the span is
    /// included whatever `--context` requests; an empty enhanced node has no
    /// word and appears only in `graph_bindings`.
    pub words: Vec<EvidenceWord>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EvidenceSpan {
    pub kind: String,
    pub start: u64,
    pub end: u64,
    pub head: Option<u64>,
    pub label: Option<String>,
    pub governor: Option<u64>,
}

/// One word of [`MatchEvidence`]. A value the token does not carry is `null`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EvidenceWord {
    /// Sentence-local word number: the token index plus one, the identity
    /// CoNLL-U `ID` and `dep.head` use.
    pub word: u64,
    /// Capture and graph-node names bound to this word, in name order; an
    /// edge binding contributes `NAME.head` and `NAME.dependent`. Empty for
    /// an unnamed word of the span.
    pub roles: Vec<String>,
    /// Whether the word lies inside the published `span`.
    pub in_span: bool,
    pub text: Option<String>,
    pub lemma: Option<String>,
    pub norm: Option<String>,
    pub upos: Option<String>,
    pub xpos: Option<String>,
    /// `dep.head`: the head's word number, `0` for the root.
    pub head: Option<String>,
    /// `dep.rel`: the relation to the head.
    pub rel: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LexicalMatchData {
    pub term: String,
    pub matched_by: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SummaryData {
    pub pattern: String,
    /// The document ordinal this count is confined to, under `--by-document`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<u64>,
    pub group: SummaryGroupData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_width: Option<u64>,
    pub count: u64,
    pub rank: u64,
}

/// Records admitted to grouping after catalog policy, before unkeyed omission or top selection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PatternGroupingCoverage {
    pub pattern: String,
    pub records_presented: u64,
    pub records_grouped: u64,
    pub records_unkeyed: u64,
}

/// One document with at least one admitted sentence in a `--by-document`
/// summary, published whether or not any pattern matched in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DocumentData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grouping_coverage: Option<Vec<PatternGroupingCoverage>>,
    pub document: u64,
    pub source_name: String,
    pub sentences_admitted: u64,
    pub tokens_admitted: u64,
    /// The `@document.KEY` fields selected with `--source-metadata`, shaped
    /// as on a `match` record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "source_metadata_schema")]
    pub source_metadata: Option<std::sync::Arc<serde_json::Map<String, serde_json::Value>>>,
}

/// One section label in a `--by-section` summary, published when at least one
/// admitted sentence carries it. A sentence carrying several labels is counted
/// under each of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SectionData {
    /// The section label; `null` for admitted sentences that carry no label.
    pub label: Option<String>,
    pub sentences_admitted: u64,
    pub tokens_admitted: u64,
    /// Every published pattern, in catalog order, including those with no
    /// match in this section.
    pub patterns: Vec<PatternCount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern_metadata: Option<SectionPatternMetadata>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SectionPatternMetadata {
    #[serde(flatten)]
    pub selection: PatternMetadataRequest,
    pub groups: Vec<SectionPatternGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PatternMetadataRequest {
    pub filter: Option<String>,
    pub group_by: Option<String>,
    pub omitted_patterns: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SectionPatternGroup {
    pub value: String,
    pub patterns: Vec<String>,
    pub matches: u64,
    pub pattern_sentences: u64,
}

/// One value of the document metadata key in a `--by-metadata` summary,
/// published when at least one admitted sentence lies in a document with that
/// value. A document listing several values is counted under each of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MetadataValueData {
    /// The `@document.KEY` selector the run counts by.
    pub key: String,
    /// The value as `--where` compares it; `null` for documents without the
    /// key or with an empty list.
    pub value: Option<String>,
    /// Documents with this value and at least one admitted sentence.
    pub documents_admitted: u64,
    pub sentences_admitted: u64,
    pub tokens_admitted: u64,
    /// Every published pattern, in catalog order, including those with no
    /// match under this value.
    pub patterns: Vec<PatternCount>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PatternCount {
    pub pattern: String,
    pub matches: u64,
    /// Admitted sentences in this section or value with at least one match.
    pub sentences_matched: u64,
}

#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SummaryGroupData {
    Surface { value: String },
    Unit { value: String },
    Term { value: String },
    Key { fields: Vec<ProtocolKeyField> },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RunCounters {
    /// Documents with at least one sentence counted in `sentences_admitted`.
    pub documents_admitted: u64,
    pub sentences_admitted: u64,
    /// Admitted sentences excluded by an exact necessary-condition proof.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sentences_proven_absent: u64,
    /// Admitted sentences with at least one match of any pattern, counted once
    /// per sentence however many patterns match it.
    pub sentences_matched: u64,
    /// Tokens in the sentences the matcher ran, which excludes the sentences
    /// counted in `sentences_proven_absent`; the admitted-token count is the
    /// sum of `tokens_admitted` over the `document` records of `--by-document`.
    pub tokens_scanned: u64,
    pub matches_found: u64,
    pub records_emitted: u64,
    /// Records dropped from keyed output because a declared `key:` capture did
    /// not participate in the match.
    ///
    /// Additive and skipped when zero, so a catalog declaring no key is
    /// byte-identical to before. Present because a dropped row must be
    /// countable: silently omitting it would make a partial result look
    /// complete.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub records_unkeyed: u64,
    /// Captures dropped because a span rewrite removed the tokens they covered.
    ///
    /// Additive and skipped when zero. Present because the published `captures`
    /// field is mode-dependent: without a count, a consumer comparing a default
    /// run against a raw one sees captures vanish with no evidence that policy,
    /// rather than matching, is what removed them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub captures_dropped: u64,
    /// Records published without character offsets on a run that otherwise
    /// supplies them.
    ///
    /// Additive and skipped when zero. A run that declares `char_offsets:
    /// false` never increments it — that absence is the declaration's, not a
    /// per-record fact — so a nonzero count means specifically that some
    /// sentences withdrew offsets while others kept them, which for CoNLL-U is
    /// a `# text` comment its own rows do not reconstruct.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offsets_omitted: u64,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if requires a by-reference predicate"
)]
fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ResourceHighWater {
    pub staged_raw_bytes: u64,
    pub tokenized_bytes: u64,
    pub temporary_storage_bytes: u64,
    pub execution_limits: ExecutionLimits,
    pub temporary_storage_limits: TemporaryStorageLimits,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CommittedPrefix {
    pub corpus_sentence_ordinal: u64,
    pub sequence: u64,
}

/// What a scope report's counts cover.
///
/// A `--limit`ed run stops mid-stream, and by then the reader has run ahead of
/// the matcher: a direct source crosses document boundaries to fill a batch
/// while the runner can stop inside an earlier partition. Carrying the basis
/// lets a consumer decide whether it holds a corpus denominator without
/// knowing which path produced the record or reasoning about batch sizes.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ScopeBasis {
    /// The complete corpus. Every prepared run, whose universe is precomputed
    /// from the artifact, and any direct run that reached the end of its
    /// input.
    #[default]
    Corpus,
    /// The prefix the reader observed before the run stopped. Neither the
    /// whole corpus nor the matched prefix, and its exact extent depends on
    /// the batching limits in force.
    ObservedPrefix,
}

pub use lingrep_core::scope::{ScopeOverflow, ScopeUniverse};

/// The scope clause a run applied, and the universe it observed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ScopeReport {
    /// The clause as parsed. A frequency under scope is a claim about the
    /// scoped universe, so the output names it.
    pub clause: String,
    /// What `documents` and `sentences` are counts *of*. Only
    /// [`ScopeBasis::Corpus`] licenses using them as a corpus denominator.
    pub basis: ScopeBasis,
    pub documents: ScopeUniverse,
    pub sentences: ScopeUniverse,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RetainedMatches {
    pub algorithm: String,
    pub unit: String,
    pub seed: u64,
    pub capacity: u32,
    pub max_bytes: u64,
    pub seen: u64,
    pub retained: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct QueryComplete {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grouping_coverage: Option<Vec<PatternGroupingCoverage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retained_matches: Option<RetainedMatches>,
    pub coverage: Coverage,
    #[serde(flatten)]
    pub corpus: CompleteCorpus,
    pub counters: RunCounters,
    pub elapsed_millis: u64,
    pub resources: ResourceHighWater,
    pub committed_prefix: Option<CommittedPrefix>,
    pub inventory: Option<InventoryStats>,
    pub termination: Termination,
    /// Present only on a scoped run, so an unscoped run stays byte-identical
    /// under `lingrep.query/v2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ScopeReport>,
}

/// The `lingrep.query/v2` fields whose value legitimately differs between two
/// runs of the same catalog over the same input.
///
/// Establishing that a change publishes the same records is how every
/// performance campaign discharges the output-parity requirement of
/// `docs/PERFORMANCE_REQUIREMENTS.md`, and a stream cannot be compared
/// byte-for-byte until these are neutralized. The list belongs beside the schema
/// rather than in whatever script is doing the comparing: it is a property of
/// what the current contract publishes, so a field added to a later contract is noticed here
/// instead of silently defeating a parity check.
///
/// Three entries, each earned: `run_id` identifies the run and appears on
/// `run` and on every diagnostic; `elapsed_millis` is wall-clock and appears
/// on `complete`; `temporary_storage_bytes` is a resource high-water mark
/// whose exact value can vary with parallel spill scheduling. None changes the
/// records a run publishes.
pub const RUN_VARIANT_FIELDS: [&str; 3] = ["run_id", "elapsed_millis", "temporary_storage_bytes"];

/// Replaces every [`RUN_VARIANT_FIELDS`] value in `event` with null, in place.
///
/// Matches by key name at any depth, because `run_id` is nested one level
/// under `data` on a `run` record and two under a diagnostic's. A key that
/// shares one of these names and does not vary per run is replaced too, so add
/// an entry only for a field whose value differs between otherwise identical
/// runs.
pub fn normalize_run_variance(event: &mut serde_json::Value) {
    match event {
        serde_json::Value::Object(fields) => {
            for (key, value) in fields.iter_mut() {
                if RUN_VARIANT_FIELDS.contains(&key.as_str()) {
                    *value = serde_json::Value::Null;
                } else {
                    normalize_run_variance(value);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                normalize_run_variance(item);
            }
        }
        _ => {}
    }
}

fn interpretations_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let scalar = serde_json::json!({"type": ["string", "integer", "boolean"]});
    schemars::json_schema!({
        "type": "array",
        "items": {
            "type": "object", "required": ["roles"],
            "properties": {
                "roles": {"type": "array", "items": {
                    "type": "object", "required": ["role", "start", "end", "labels"],
                    "properties": {
                        "role": {"type": "string"}, "start": {"type": "integer", "minimum": 0},
                        "end": {"type": "integer", "minimum": 0},
                        "labels": {"type": "object", "additionalProperties": scalar}
                    }
                }},
                "classification": {"type": "object", "additionalProperties": {"type": "array", "items": scalar}}
            }
        }
    })
}

fn source_metadata_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type":["object","null"],
        "additionalProperties":false,
        "properties":{
            "document":{"type":"object"},
            "sentence":{"type":"object"},
            "divisions":{"type":"array","maxItems":256,"items":{
                "type":"object","additionalProperties":false,"required":["id","kind","parent_id","source_id","metadata"],
                "properties":{"source_id":{"type":["string","null"],"maxLength":256},"id":{"type":"integer","minimum":0},"kind":{"type":"string","minLength":1,"maxLength":256},"parent_id":{"type":["integer","null"],"minimum":0},"metadata":{"type":"object"}}
            }}
        }
    })
}

#[cfg(test)]
mod run_variance_tests {
    use super::{RUN_VARIANT_FIELDS, normalize_run_variance};

    #[test]
    fn every_named_field_is_neutralized_at_any_depth() {
        let mut event = serde_json::json!({
            "type": "run",
            "data": {"run_id": "abc", "nested": {"elapsed_millis": 12}},
            "list": [{"run_id": "def"}],
        });
        normalize_run_variance(&mut event);
        assert_eq!(
            event,
            serde_json::json!({
                "type": "run",
                "data": {"run_id": null, "nested": {"elapsed_millis": null}},
                "list": [{"run_id": null}],
            })
        );
    }

    /// Neutralizing is not blanking the record: a stream normalized this way
    /// must still report a genuine difference, or the parity check it serves
    /// would pass on anything.
    #[test]
    fn a_difference_outside_the_named_fields_survives() {
        let render = |sequence: u64| {
            let mut event = serde_json::json!({
                "data": {"run_id": "abc", "sequence": sequence},
            });
            normalize_run_variance(&mut event);
            event
        };
        assert_ne!(render(0), render(1));
    }

    /// Parallel aggregation can reach the same exact rows through different
    /// spill schedules, so its temporary-storage high-water mark is a run
    /// observation rather than semantic output. Performance parity must not
    /// reject two otherwise identical streams on that value alone.
    #[test]
    fn temporary_storage_high_water_is_neutralized() {
        let render = |temporary_storage_bytes: u64| {
            let mut event = serde_json::json!({
                "type": "complete",
                "data": {
                    "resources": {"temporary_storage_bytes": temporary_storage_bytes},
                    "counters": {"records_emitted": 42}
                }
            });
            normalize_run_variance(&mut event);
            event
        };
        assert_eq!(render(10), render(20));
    }

    #[test]
    fn the_list_is_the_three_fields_the_contract_names() {
        assert_eq!(
            RUN_VARIANT_FIELDS,
            ["run_id", "elapsed_millis", "temporary_storage_bytes"]
        );
    }
}
