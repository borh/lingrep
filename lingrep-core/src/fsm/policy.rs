//! Result-policy vocabulary and per-sentence publication engine.
//!
//! Matching produces canonical raw matches. Policy determines which records are
//! published, how their spans are shaped, and under which names, without
//! modifying the raw match stream.
//!
//! The policy program evaluates survival and span narrowing before
//! [`apply_policy_records`] runs each record's transform list in declaration
//! order. Derived anchor positions are supplied via
//! [`crate::fsm::AnchorEvaluator`].

#[cfg(feature = "bench-instrumentation")]
use crate::pipeline_work::{self, Counter};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter, Write as _};

use compact_str::CompactString;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::fsm::matcher::predicate::{PredicateCatalog, PredicateId};
use crate::fsm::policy_engine::ProgramStats;
use crate::fsm::types::{Capture, Match};
use crate::token_match::{
    AttributeKey, AttributeKind, SequenceToken, TokenInfoTrait, TokenSequence,
};

/// Metadata keys recognized as per-definition policy declarations.
pub const POLICY_KEYS: &[&str] = &[
    "output_name",
    "groups",
    "priority_order",
    "key",
    "publish",
    "transform",
    "tags",
    "render",
];

/// Named unit renderers available to `render:`.
///
/// Adding any entry changes `render:` semantics and requires advancing
/// [`crate::fsm::POLICY_SEMANTICS_IDENTITY`] in the same commit.
pub const RENDERER_REGISTRY: &[&str] = &[];

/// Compiled single-token predicate used as a transform guard.
///
/// Uses the matcher's token-predicate semantics: a token lacking a tested
/// attribute satisfies neither polarity of uncomplemented operators.
#[derive(Clone)]
pub struct CompiledGuard {
    /// Attribute constraints; empty matches every token.
    attrs: Vec<crate::fsm::SymbolicAttrValue>,
    /// Authored source for diagnostics.
    source: String,
    catalog: PredicateCatalog,
    id: PredicateId,
}

impl CompiledGuard {
    pub(crate) fn new(attrs: Vec<crate::fsm::SymbolicAttrValue>, source: String) -> Self {
        let mut catalog = PredicateCatalog::default();
        let id = catalog.intern(&attrs);
        Self {
            attrs,
            source,
            catalog,
            id,
        }
    }

    pub(crate) fn matches<T: TokenInfoTrait>(&self, token: &T) -> bool {
        self.catalog.matches(self.id, token)
    }

    /// Attributes read by this guard.
    pub fn attributes(&self) -> impl Iterator<Item = AttributeKey> + '_ {
        self.attrs.iter().map(|attr| attr.attr.clone())
    }

    pub(crate) fn required_attribute_kinds(&self) -> Vec<(AttributeKey, AttributeKind)> {
        self.catalog.required_kinds()
    }
}

impl std::fmt::Debug for CompiledGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("CompiledGuard")
            .field(&self.source)
            .finish()
    }
}

impl PartialEq for CompiledGuard {
    /// Compares compiled attribute constraints, ignoring source formatting.
    fn eq(&self, other: &Self) -> bool {
        self.attrs == other.attrs
    }
}

impl Eq for CompiledGuard {}

/// One entry of a `transform:` list, applied once in declaration order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransformStep {
    /// Named capture that this step rewrites, or `None` to rewrite the whole
    /// record span.
    ///
    /// A scoped step modifies only the named capture and is a no-op when that
    /// capture did not participate in the match.
    pub scope: Option<CompactString>,
    pub op: TransformOp,
}

/// One operation of a `transform:` list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransformOp {
    /// Removes tokens from one edge while `drop` matches and `keep` does not,
    /// scanning monotonically inward.
    DropEdge {
        /// Scan from the start when true, or from the end when false.
        leading: bool,
        /// Matching tokens are candidates for removal.
        drop: CompiledGuard,
        /// Matching tokens stop the inward scan and remain in the span.
        keep: Option<CompiledGuard>,
    },
    /// Truncates the span before the first token that `stop` matches; leaves
    /// the span unchanged if no token matches.
    TruncateBefore { stop: CompiledGuard },
    /// Replaces one edge token's rendered surface with an attribute value
    /// mapped through `table`; `scope` selects the span containing that edge.
    Substitute {
        target: SubstituteTarget,
        /// Attribute read from the target token; tokens lacking it are left
        /// unsubstituted.
        attr: AttributeKey,
        /// `(from, to)` value rewrites applied to the attribute value; unlisted
        /// values pass through unchanged.
        table: Vec<(String, String)>,
    },
    /// Renders the unit string from the current span state, applying recorded
    /// substitutions.
    Join,
}

/// Edge token targeted by `substitute`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubstituteTarget {
    First,
    Last,
}

/// Source of one tag's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagSource {
    /// Constant value attached to every record of this definition.
    Static(String),
    /// `(capture, value)` pairs sorted by capture name; emits `value` when
    /// exactly one listed capture participated in the match.
    CapturePresence(Vec<(CompactString, String)>),
    /// Projects an attribute from a capture proven to contain exactly one token.
    Projection {
        capture: CompactString,
        attr: AttributeKey,
    },
}

/// Allowed distance before an anchor for `admit … terminal:`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminal {
    /// Record must end at the anchor (`end == anchor`).
    Exact,
    /// Record must end at most this many tokens before the anchor.
    /// `Within(0)` is equivalent to [`Terminal::Exact`].
    Within(u32),
}

impl Terminal {
    /// Tests an exclusive `end` against `anchor`; ends past the anchor are
    /// rejected at every distance.
    #[must_use]
    pub fn admits(self, end: usize, anchor: usize) -> bool {
        match self {
            Self::Exact => end == anchor,
            Self::Within(allowed) => anchor
                .checked_sub(end)
                .is_some_and(|distance| distance <= allowed as usize),
        }
    }
}

/// One definition's declared publication policy.
///
/// Definitions declaring no policy keys have no entry in
/// [`CatalogPolicy::entries`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PatternPolicy {
    /// Published name replacing the definition's authored name.
    pub output_name: Option<CompactString>,
    /// Groups selectable as `%name` from a `policy` block.
    pub groups: Vec<CompactString>,
    /// Rank read by [`Criterion::PriorityOrder`](crate::fsm::policy_program::Criterion);
    /// lower wins, defaulting to `0`.
    pub priority_order: Option<i64>,
    /// Ordered key projections for grouping and counting.
    pub key: Vec<KeyProjection>,
    /// Additional token attributes included in the run's projection without
    /// constraining matches or requiring a specific value kind.
    pub publish: Vec<AttributeKey>,
    /// Ordered record transformations, applied once each.
    pub transform: Vec<TransformStep>,
    /// Per-instance annotations, in catalog order.
    pub tags: Vec<(CompactString, TagSource)>,
    /// Named renderer from [`RENDERER_REGISTRY`].
    pub render: Option<CompactString>,
}

/// Positional selector specifying which tokens of a capture a key field reads.
///
/// Captures wider than one token require an explicit `first`, `last`, or `span`
/// selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyComponent {
    /// The capture's sole token, statically proven one token wide.
    #[default]
    Sole,
    /// Leftmost token.
    First,
    /// Rightmost token.
    Last,
    /// All tokens concatenated in order with no separator.
    Span,
}

impl KeyComponent {
    /// Explicit authored component names accepted by the parser.
    pub const EXPLICIT_NAMES: &'static [&'static str] = &["first", "last", "span"];

    /// Parses an authored component name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "first" => Some(Self::First),
            "last" => Some(Self::Last),
            "span" => Some(Self::Span),
            _ => None,
        }
    }
}

/// Span or binding targeted by one record-key field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyTarget {
    /// Complete published match, statically proven one token wide.
    Match,
    /// Named capture and the component of its span to read.
    Capture {
        name: CompactString,
        component: KeyComponent,
    },
    /// Named enhanced graph node.
    GraphNode { name: CompactString },
    /// Named enhanced edge; exposes its `rel` value.
    GraphEdge { name: CompactString },
    /// Numeric value of a named dependent count or occurrence measurement.
    Count { name: CompactString },
    /// Authored member that produced a lexical occurrence.
    LexicalTerm,
    /// Per-token values across the raw lexical occurrence span.
    LexicalSegments,
}

/// One field of a record key, retained in authored order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyProjection {
    pub target: KeyTarget,
    /// The attribute to read off them.
    pub attribute: AttributeKey,
    canonical_name: CompactString,
    capture_path: Option<CompactString>,
    deep_feature: bool,
}

impl KeyProjection {
    #[must_use]
    pub fn match_attribute(attribute: AttributeKey) -> Self {
        let canonical_name = CompactString::new(attribute.as_str());
        Self {
            target: KeyTarget::Match,
            attribute,
            canonical_name,
            capture_path: None,
            deep_feature: false,
        }
    }

    #[must_use]
    pub fn capture(
        name: impl Into<CompactString>,
        component: KeyComponent,
        attribute: AttributeKey,
    ) -> Self {
        let name = name.into();
        let component_name = match component {
            KeyComponent::Sole => "",
            KeyComponent::First => ".first",
            KeyComponent::Last => ".last",
            KeyComponent::Span => ".span",
        };
        let canonical_name = format!("${name}{component_name}.{attribute}").into();
        Self {
            target: KeyTarget::Capture { name, component },
            attribute,
            canonical_name,
            capture_path: None,
            deep_feature: false,
        }
    }

    #[must_use]
    pub(crate) fn unresolved_edge_relation(name: impl Into<CompactString>) -> Self {
        let name = name.into();
        Self {
            target: KeyTarget::Capture {
                name: name.clone(),
                component: KeyComponent::Sole,
            },
            attribute: AttributeKey::new("dep.rel").expect("dep.rel is canonical"),
            canonical_name: format!("${name}.rel").into(),
            capture_path: None,
            deep_feature: false,
        }
    }

    pub(crate) fn bind_capture_path(&mut self, path: CompactString) {
        self.capture_path = Some(path);
    }

    pub(crate) fn retarget_graph_node(&mut self, name: CompactString) {
        self.target = KeyTarget::GraphNode { name };
    }

    pub(crate) fn retarget_graph_edge(&mut self, name: CompactString) {
        self.target = KeyTarget::GraphEdge { name };
    }

    pub(crate) fn with_deep_feature(mut self) -> Self {
        self.canonical_name = format!("deep({})", self.canonical_name).into();
        self.deep_feature = true;
        self
    }

    fn project_scalar(&self, value: &str) -> Option<String> {
        let value = if self.deep_feature {
            super::types::split_deep_relation(value)?.1?
        } else {
            value
        };
        Some(value.to_owned())
    }

    #[must_use]
    pub(crate) fn count(name: &str) -> Self {
        Self {
            target: KeyTarget::Count { name: name.into() },
            attribute: AttributeKey::new("graph.count").expect("qualified attribute"),
            canonical_name: format!("${name}").into(),
            capture_path: None,
            deep_feature: false,
        }
    }

    #[must_use]
    pub fn lexical_term() -> Self {
        Self {
            target: KeyTarget::LexicalTerm,
            attribute: AttributeKey::new("text").expect("form is canonical"),
            canonical_name: CompactString::const_new("term"),
            capture_path: None,
            deep_feature: false,
        }
    }

    #[must_use]
    pub fn lexical_segments(attribute: AttributeKey) -> Self {
        let canonical_name = format!("segments({attribute})").into();
        Self {
            target: KeyTarget::LexicalSegments,
            attribute,
            canonical_name,
            capture_path: None,
            deep_feature: false,
        }
    }

    /// Canonical source spelling, also used as the published field name.
    #[must_use]
    pub fn name(&self) -> CompactString {
        self.canonical_name.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProjectedKeyField {
    pub name: CompactString,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LexicalProjectedKeyValue {
    Scalar(String),
    Segments(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LexicalProjectedKeyField {
    pub name: CompactString,
    pub value: LexicalProjectedKeyValue,
}

impl PatternPolicy {
    /// Returns true when no policy field is set; empty entries are not stored
    /// in [`CatalogPolicy`].
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Priority rank used by `priority_order`, defaulting to `0`.
    #[must_use]
    pub fn order(&self) -> i64 {
        self.priority_order.unwrap_or(0)
    }
}

/// Structural BLAKE3 identity of a catalog's declared anchor set.
///
/// [`Self::default`] identifies a catalog declaring no anchors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnchorSetDigest([u8; 32]);

impl AnchorSetDigest {
    pub(crate) const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

/// An unavailable anchor position or a mismatch between the policy and the
/// positions' catalog.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AnchorError {
    /// Positions were computed by a catalog declaring a different anchor set.
    #[error("anchor positions were computed by a catalog declaring a different anchor set")]
    CatalogMismatch,
    /// The catalog declares no anchor by this name.
    #[error("no anchor named `{0}` is declared by this catalog")]
    Unknown(CompactString),
}

/// Reports the first unresolved `admit` anchor in authored order, with its
/// name and underlying error.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("an `admit` statement measures against anchor `{anchor}`: {cause}")]
pub struct AnchorResolutionError {
    pub anchor: CompactString,
    #[source]
    pub cause: AnchorError,
}

/// Derived anchor positions for one sentence, verified by structural
/// [`AnchorSetDigest`].
///
/// Missing entries return [`AnchorError::Unknown`] rather than falling back to
/// the sentence end.
#[derive(Clone, Debug)]
pub struct AnchorPositions {
    digest: AnchorSetDigest,
    positions: BTreeMap<CompactString, usize>,
}

impl AnchorPositions {
    /// Returns the position of `name` after verifying `expected` against the
    /// digest carried by these positions.
    ///
    /// # Errors
    ///
    /// Returns [`AnchorError::CatalogMismatch`] if `expected` differs, or
    /// [`AnchorError::Unknown`] if `name` is absent.
    pub fn get(&self, name: &str, expected: &AnchorSetDigest) -> Result<usize, AnchorError> {
        if self.digest != *expected {
            return Err(AnchorError::CatalogMismatch);
        }
        self.positions
            .get(name)
            .copied()
            .ok_or_else(|| AnchorError::Unknown(CompactString::new(name)))
    }

    pub(crate) fn new(digest: AnchorSetDigest, positions: BTreeMap<CompactString, usize>) -> Self {
        Self { digest, positions }
    }

    /// Constructs anchor positions directly for tests using a digest obtained
    /// from a compiled catalog.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn new_for_test(
        digest: AnchorSetDigest,
        positions: BTreeMap<CompactString, usize>,
    ) -> Self {
        Self::new(digest, positions)
    }
}

/// One `witness:` or `divergence:` sentence with its expected anchor boundary.
///
/// Authored as `…|…`, where the single `|` marks the expected token boundary.
/// Stored as the plain sentence plus the sentinel's character offset;
/// [`Display`] restores the `|` marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NestingEntry {
    sentence: String,
    sentinel: usize,
}

impl NestingEntry {
    /// Splits `…|…` into the sentence and sentinel character offset.
    ///
    /// # Errors
    ///
    /// Returns the number of `|` characters found whenever it is not `1`.
    pub(crate) fn parse(entry: &str) -> Result<Self, usize> {
        let found = entry.matches('|').count();
        if found != 1 {
            return Err(found);
        }
        let Some((before, after)) = entry.split_once('|') else {
            return Err(found);
        };
        Ok(Self {
            sentence: format!("{before}{after}"),
            sentinel: before.chars().count(),
        })
    }

    /// Plain sentence text with the `|` sentinel removed.
    #[must_use]
    pub fn sentence(&self) -> &str {
        &self.sentence
    }

    /// Sentinel offset in Unicode scalar values (`char`s).
    #[must_use]
    pub fn sentinel(&self) -> usize {
        self.sentinel
    }
}

impl Display for NestingEntry {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut written = 0usize;
        for character in self.sentence.chars() {
            if written == self.sentinel {
                formatter.write_char('|')?;
            }
            formatter.write_char(character)?;
            written += 1;
        }
        if written == self.sentinel {
            formatter.write_char('|')?;
        }
        Ok(())
    }
}

/// Bounded nesting claim with non-empty witness and divergence lists,
/// validated during compilation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NestingClaim {
    /// Nesting depth unrolled by the anchor's `exclude` fragment.
    pub depth: u32,
    /// Sentences nesting to `depth` whose derived anchor must equal the sentinel.
    pub witness: Vec<NestingEntry>,
    /// Sentences nesting to `depth + 1` whose derived anchor must differ from
    /// the sentinel.
    pub divergence: Vec<NestingEntry>,
}

/// All policy declarations compiled for one catalog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogPolicy {
    /// Non-empty per-definition policies keyed by authored name in declaration
    /// order.
    entries: IndexMap<CompactString, PatternPolicy>,
    /// Derived sentence anchors mapping anchor name to `exclude` fragment name.
    anchors: BTreeMap<CompactString, CompactString>,
    /// Structural identity of [`Self::anchors`].
    anchor_digest: AnchorSetDigest,
    /// Nesting claims keyed by anchor name, matching the keys of
    /// [`Self::anchors`]; witness edits do not change [`Self::anchor_digest`].
    nesting_claims: BTreeMap<CompactString, NestingClaim>,
    /// Synthesized `__policy__<fragment>` evidence emitters mapped to the
    /// fragment name they observe; stripped at the publication seam.
    hidden: IndexMap<CompactString, CompactString>,
    /// Group membership over the catalog's complete post-synthesis definition
    /// list.
    group_index: crate::fsm::policy_program::GroupIndex,
    /// Definition domain over the catalog's complete post-synthesis definition
    /// list.
    definitions: crate::fsm::policy_program::DefinitionDomain,
    /// Bound policy program, empty when no `policy` block is declared.
    program: crate::fsm::policy_program::BoundProgram,
    selected_name: Option<CompactString>,
}

/// Complete inputs for constructing an immutable [`CatalogPolicy`] in one step.
#[derive(Default)]
pub struct CatalogPolicyParts {
    /// See [`CatalogPolicy::entries`].
    pub entries: IndexMap<CompactString, PatternPolicy>,
    /// See [`CatalogPolicy::anchors`].
    pub anchors: BTreeMap<CompactString, CompactString>,
    /// See [`CatalogPolicy::anchor_digest`].
    pub anchor_digest: AnchorSetDigest,
    /// See [`CatalogPolicy::nesting_claims`].
    pub nesting_claims: BTreeMap<CompactString, NestingClaim>,
    /// See [`CatalogPolicy::hidden`].
    pub hidden: IndexMap<CompactString, CompactString>,
    /// See [`CatalogPolicy::group_index`].
    pub group_index: crate::fsm::policy_program::GroupIndex,
    /// See [`CatalogPolicy::definitions`].
    pub definitions: crate::fsm::policy_program::DefinitionDomain,
    /// See [`CatalogPolicy::program`].
    pub program: crate::fsm::policy_program::BoundProgram,
}

impl CatalogPolicy {
    /// Assembles a [`CatalogPolicy`] from its parts.
    #[must_use]
    pub fn from_parts(parts: CatalogPolicyParts) -> Self {
        Self {
            entries: parts.entries,
            anchors: parts.anchors,
            anchor_digest: parts.anchor_digest,
            nesting_claims: parts.nesting_claims,
            hidden: parts.hidden,
            group_index: parts.group_index,
            definitions: parts.definitions,
            program: parts.program,
            selected_name: None,
        }
    }

    /// The ordered policy program, in authored order.
    ///
    /// Empty for a catalog declaring no `policy` block.
    #[must_use]
    pub fn program(&self) -> &crate::fsm::policy_program::BoundProgram {
        &self.program
    }

    #[must_use]
    pub(crate) fn with_overlaps(mut self, overlaps: crate::fsm::policy_program::Overlaps) -> Self {
        self.program = self.program.with_overlaps(overlaps);
        self
    }

    pub(crate) fn select_name(&mut self, name: &str) {
        self.selected_name = Some(name.into());
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.selected_name.is_some()
    }

    pub(crate) fn selects_name(&self, name: &str) -> bool {
        self.selected_name
            .as_deref()
            .is_none_or(|selected| name == selected)
    }

    pub(crate) fn includes_raw(&self, record: &Match) -> bool {
        !self.hidden.contains_key(record.pattern.as_str())
            && self.selects_name(self.published_name(&record.pattern))
    }

    /// Group membership for resolving `%name`; empty when no `groups:` key is
    /// declared.
    #[must_use]
    pub fn group_index(&self) -> &crate::fsm::policy_program::GroupIndex {
        &self.group_index
    }

    /// Distinct published names in each named catalog group.
    pub fn published_groups(&self) -> BTreeMap<&str, BTreeSet<&str>> {
        self.group_index
            .entries()
            .filter_map(|(group, members)| {
                let names = members
                    .iter()
                    .filter(|id| self.definitions.eligible().binary_search(id).is_ok())
                    .map(|id| self.published_name(self.definitions.name(*id)))
                    .filter(|name| self.selects_name(name))
                    .collect::<BTreeSet<_>>();
                (!names.is_empty()).then_some((group, names))
            })
            .collect()
    }

    /// The catalog's definitions, for resolving an authored name.
    ///
    /// Empty for a catalog declaring no policy at all.
    #[must_use]
    pub fn definitions(&self) -> &crate::fsm::policy_program::DefinitionDomain {
        &self.definitions
    }

    /// Derived sentence anchors: anchor name to the `exclude` fragment's name.
    #[must_use]
    pub fn anchors(&self) -> &BTreeMap<CompactString, CompactString> {
        &self.anchors
    }

    /// Structural identity of [`Self::anchors`].
    #[must_use]
    pub fn anchor_digest(&self) -> &AnchorSetDigest {
        &self.anchor_digest
    }

    /// Nesting claims keyed by anchor name.
    #[must_use]
    pub fn nesting_claims(&self) -> &BTreeMap<CompactString, NestingClaim> {
        &self.nesting_claims
    }

    /// Synthesized emitters: `__policy__<fragment>` to the fragment's name.
    #[must_use]
    pub fn hidden(&self) -> &IndexMap<CompactString, CompactString> {
        &self.hidden
    }
}

impl CatalogPolicy {
    /// Returns true if the catalog declares any per-definition policy entry or
    /// any policy-program statement.
    #[must_use]
    pub fn declared(&self) -> bool {
        !self.entries.is_empty() || !self.program.ops.is_empty()
    }

    /// The policy declared for `name`, if any.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&PatternPolicy> {
        self.entries.get(name)
    }

    /// Every declared entry, by definition name, in declaration order.
    #[must_use]
    pub fn entries(&self) -> &IndexMap<CompactString, PatternPolicy> {
        &self.entries
    }

    /// Returns true if any `admit` statement in the program references an anchor.
    #[must_use]
    pub fn program_names_an_anchor(&self) -> bool {
        self.program
            .ops
            .iter()
            .any(|op| matches!(op, crate::fsm::policy_program::BoundOp::Admit { .. }))
    }

    /// Sorted, deduplicated token attributes read or published by this policy
    /// (`key:`, `publish:`, transform guards, `substitute`, `join`, and tag
    /// projections).
    ///
    /// Combine with [`CompiledCatalog::required_attributes`] via
    /// [`crate::execution::cached_run_attributes`].
    ///
    /// [`CompiledCatalog::required_attributes`]: crate::fsm::CompiledCatalog::required_attributes
    #[must_use]
    pub fn projected_attributes(&self) -> Vec<AttributeKey> {
        let mut attributes = BTreeSet::new();
        for policy in self.entries.values() {
            attributes.extend(
                policy
                    .key
                    .iter()
                    .filter(|field| {
                        !(matches!(
                            field.target,
                            KeyTarget::GraphEdge { .. } | KeyTarget::Count { .. }
                        ) || matches!(field.target, KeyTarget::GraphNode { .. })
                            && matches!(field.attribute.as_str(), "node.kind" | "node.id"))
                    })
                    .map(|field| field.attribute.clone()),
            );
            attributes.extend(policy.publish.iter().cloned());
            for step in &policy.transform {
                match &step.op {
                    TransformOp::DropEdge { drop, keep, .. } => {
                        attributes.extend(drop.attributes());
                        attributes.extend(keep.iter().flat_map(CompiledGuard::attributes));
                    }
                    TransformOp::TruncateBefore { stop } => {
                        attributes.extend(stop.attributes());
                    }
                    TransformOp::Substitute { attr, .. } => {
                        attributes.insert(attr.clone());
                    }
                    TransformOp::Join => {
                        attributes.insert(unit_surface().clone());
                    }
                }
            }
            for (_, source) in &policy.tags {
                match source {
                    TagSource::Projection { attr, .. } => {
                        attributes.insert(attr.clone());
                    }
                    TagSource::Static(_) | TagSource::CapturePresence(_) => {}
                }
            }
        }
        attributes.into_iter().collect()
    }

    /// Value kinds required by every token attribute read during publication.
    pub(crate) fn required_attribute_kinds(&self) -> Vec<(AttributeKey, AttributeKind)> {
        let mut requirements = BTreeSet::new();
        for policy in self.entries.values() {
            requirements.extend(
                policy
                    .key
                    .iter()
                    .filter(|field| {
                        !(matches!(
                            field.target,
                            KeyTarget::LexicalTerm
                                | KeyTarget::GraphEdge { .. }
                                | KeyTarget::Count { .. }
                        ) || matches!(field.target, KeyTarget::GraphNode { .. })
                            && matches!(field.attribute.as_str(), "node.kind" | "node.id"))
                    })
                    .map(|field| (field.attribute.clone(), AttributeKind::Scalar)),
            );
            for step in &policy.transform {
                match &step.op {
                    TransformOp::DropEdge { drop, keep, .. } => {
                        requirements.extend(drop.required_attribute_kinds());
                        requirements.extend(
                            keep.iter()
                                .flat_map(CompiledGuard::required_attribute_kinds),
                        );
                    }
                    TransformOp::TruncateBefore { stop } => {
                        requirements.extend(stop.required_attribute_kinds());
                    }
                    TransformOp::Substitute { attr, .. } => {
                        requirements.insert((attr.clone(), AttributeKind::Scalar));
                    }
                    TransformOp::Join => {
                        requirements.insert((unit_surface().clone(), AttributeKind::Scalar));
                    }
                }
            }
            requirements.extend(policy.tags.iter().filter_map(|(_, source)| match source {
                TagSource::Projection { attr, .. } => Some((attr.clone(), AttributeKind::Scalar)),
                TagSource::Static(_) | TagSource::CapturePresence(_) => None,
            }));
        }
        requirements.into_iter().collect()
    }

    /// Published name for `definition` (`output_name` if declared, otherwise
    /// `definition`).
    ///
    /// Multiple definitions may map to the same published name; use
    /// [`Self::published_names`] to deduplicate.
    #[must_use]
    pub fn published_name<'a>(&'a self, definition: &'a str) -> &'a str {
        self.get(definition)
            .and_then(|entry| entry.output_name.as_deref())
            .unwrap_or(definition)
    }

    /// Returns distinct published names in the supplied definition order.
    #[must_use]
    pub fn published_names<'a>(
        &'a self,
        definitions: impl IntoIterator<Item = &'a str>,
    ) -> Vec<&'a str> {
        self.published_entries(definitions.into_iter().map(|name| (name, ())))
            .map(|(name, ())| name)
            .collect()
    }

    /// Maps entries to published names, keeping the first entry per name in input order.
    pub fn published_entries<'a, T>(
        &'a self,
        definitions: impl IntoIterator<Item = (&'a str, T)>,
    ) -> impl Iterator<Item = (&'a str, T)> {
        let mut seen = BTreeSet::new();
        definitions
            .into_iter()
            .map(move |(definition, entry)| (self.published_name(definition), entry))
            .filter(move |(name, _)| self.selects_name(name))
            .filter(move |(name, _)| seen.insert(*name))
    }
}

/// The name prefix reserved for synthesized policy emitters.
///
/// Source-authored definitions may not start with it (the compiler rejects
/// them), which is what keeps synthesis from colliding with a catalog name.
pub const HIDDEN_PREFIX: &str = "__policy__";

/// Whether `name` is a synthesized policy emitter.
#[must_use]
pub fn is_hidden(name: &str) -> bool {
    name.starts_with(HIDDEN_PREFIX)
}

/// Per-sentence policy statistics for dropped captures and unkeyed records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PolicyStats {
    /// Captures dropped because a span rewrite removed part or all of their span.
    pub captures_dropped: u64,
    /// Records whose declared `key:` could not be projected (missing capture,
    /// dropped capture, or absent attribute).
    pub records_unkeyed: u64,
}

impl PolicyStats {
    pub(crate) fn merge_from(&mut self, other: Self) {
        self.captures_dropped += other.captures_dropped;
        self.records_unkeyed += other.records_unkeyed;
    }
}

/// Removes synthesized `__policy__` evidence records (and unselected names)
/// from a raw match slice.
#[must_use]
pub fn strip_hidden(policy: &CatalogPolicy, matches: &[Match]) -> Vec<Match> {
    if policy.hidden.is_empty() && !policy.has_selection() {
        return matches.to_vec();
    }
    matches
        .iter()
        .filter(|record| policy.includes_raw(record))
        .cloned()
        .collect()
}

/// Projects one record's declared key in catalog order, or returns `None` when
/// no `key:` is declared or a referenced capture or attribute is absent.
pub fn project_key<S: TokenSequence + ?Sized>(
    policy: &CatalogPolicy,
    matched: &Match,
    tokens: &S,
) -> Option<Vec<ProjectedKeyField>> {
    let declared = &policy.get(&matched.pattern)?.key;
    project_key_fields(
        declared,
        matched.start..matched.end,
        &matched.captures,
        &matched.graph_bindings,
        &[],
        tokens,
    )
}

/// Projects declared key fields over explicit captures and `substitute`
/// overrides (applied only when reading [`unit_surface`]).
fn project_key_fields<S: TokenSequence + ?Sized>(
    declared: &[KeyProjection],
    match_span: std::ops::Range<usize>,
    captures: &[Capture],
    graph_bindings: &[crate::fsm::GraphBinding],
    overrides: &[(usize, String)],
    tokens: &S,
) -> Option<Vec<ProjectedKeyField>> {
    if declared.is_empty() {
        return None;
    }
    let mut projected = Vec::with_capacity(declared.len());
    for field in declared {
        if let KeyTarget::Count { name } = &field.target {
            let value = graph_bindings.iter().find_map(|binding| match binding {
                crate::fsm::GraphBinding::Count {
                    name: binding_name,
                    value,
                } if name == binding_name => value.map(|v| v.to_string()),
                crate::fsm::GraphBinding::Measure {
                    name: binding_name,
                    value,
                } if name == binding_name => value.number().map(|v| v.to_string()),
                _ => None,
            })?;
            projected.push(ProjectedKeyField {
                name: field.name(),
                value,
            });
            continue;
        }
        if let KeyTarget::GraphNode { name } | KeyTarget::GraphEdge { name } = &field.target {
            let binding = graph_bindings
                .iter()
                .find(|binding| binding.name() == name.as_str())?;
            projected.push(ProjectedKeyField {
                name: field.name(),
                value: field.project_scalar(match binding {
                    crate::fsm::GraphBinding::Node {
                        node: crate::corpus::conllu::EnhancedNodeId::Word { token_index },
                        ..
                    } if !matches!(field.attribute.as_str(), "node.kind" | "node.id") => {
                        tokens.scalar_key(*token_index, &field.attribute)?
                    }
                    _ => binding.scalar(&field.attribute)?,
                })?,
            });
            continue;
        }
        let (start, end, component) = match &field.target {
            KeyTarget::Match => (match_span.start, match_span.end, KeyComponent::Sole),
            KeyTarget::Capture { name, component } => {
                let capture = captures.iter().find(|capture| {
                    field
                        .capture_path
                        .as_ref()
                        .map_or_else(|| capture.name == *name, |path| capture.path == *path)
                })?;
                (capture.start, capture.end, *component)
            }
            KeyTarget::GraphNode { .. }
            | KeyTarget::GraphEdge { .. }
            | KeyTarget::LexicalTerm
            | KeyTarget::LexicalSegments
            | KeyTarget::Count { .. } => return None,
        };
        if start >= end || end > tokens.len() {
            return None;
        }
        let substituted = |index: usize| -> Option<&str> {
            (field.attribute == *unit_surface())
                .then(|| {
                    overrides
                        .iter()
                        .find(|(at, _)| *at == index)
                        .map(|(_, value)| value.as_str())
                })
                .flatten()
        };
        let read = |index: usize| -> Option<String> {
            match substituted(index) {
                Some(value) => Some(value.to_owned()),
                None => tokens
                    .scalar_key(index, &field.attribute)
                    .and_then(|value| field.project_scalar(value)),
            }
        };
        let value = match component {
            KeyComponent::Sole | KeyComponent::First => read(start)?,
            KeyComponent::Last => read(end - 1)?,
            KeyComponent::Span => {
                let mut joined = String::new();
                for index in start..end {
                    joined.push_str(&read(index)?);
                }
                joined
            }
        };
        projected.push(ProjectedKeyField {
            name: field.name(),
            value,
        });
    }
    Some(projected)
}

fn project_lexical_key_fields<S: TokenSequence + ?Sized>(
    declared: &[KeyProjection],
    matched: &Match,
    tokens: &S,
) -> Option<Vec<LexicalProjectedKeyField>> {
    let lexical = matched.lexical.as_deref()?;
    if matched.start > matched.end || matched.end > tokens.len() {
        return None;
    }
    declared
        .iter()
        .map(|field| {
            let value = match field.target {
                KeyTarget::LexicalTerm => {
                    LexicalProjectedKeyValue::Scalar(lexical.term.to_string())
                }
                KeyTarget::LexicalSegments => LexicalProjectedKeyValue::Segments(
                    (matched.start..matched.end)
                        .map(|index| {
                            tokens
                                .scalar_key(index, &field.attribute)
                                .map(ToString::to_string)
                        })
                        .collect::<Option<Vec<_>>>()?,
                ),
                KeyTarget::Match
                | KeyTarget::Capture { .. }
                | KeyTarget::GraphNode { .. }
                | KeyTarget::GraphEdge { .. }
                | KeyTarget::Count { .. } => return None,
            };
            Some(LexicalProjectedKeyField {
                name: field.name(),
                value,
            })
        })
        .collect()
}

/// One published record pairing raw match identity with policy-derived fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedRecord {
    /// Original canonical match, unmodified.
    pub raw: Match,
    /// Published inclusive start token index after span rewrites.
    pub start: usize,
    /// Published exclusive end token index after span rewrites.
    pub end: usize,
    /// Published name after `output_name` relabeling.
    pub name: CompactString,
    /// Rendered unit string; `None` until `join` runs.
    pub unit: Option<String>,
    /// Projected key; `None` when no `key:` is declared or projection failed
    /// (counted in [`PolicyStats::records_unkeyed`]).
    pub key: Option<Vec<ProjectedKeyField>>,
    /// Lexicon-only key whose segment projections retain token boundaries.
    pub lexical_key: Option<Vec<LexicalProjectedKeyField>>,
    /// Per-instance annotations in catalog order; absent sources are omitted.
    pub tags: Vec<(CompactString, String)>,
    /// Raw captures fully contained within the final published span; captures
    /// extending outside are dropped and counted in
    /// [`PolicyStats::captures_dropped`].
    pub components: Box<[Capture]>,
    /// Sentence-indexed surface overrides from `substitute`, consumed by
    /// `join`; overrides for removed tokens are dropped.
    pub overrides: Vec<(usize, String)>,
}

impl PublishedRecord {
    /// Converts this record to a plain [`Match`] carrying the published span,
    /// name, and surviving captures.
    #[must_use]
    pub fn into_match(self) -> Match {
        Match {
            witnesses: self.raw.witnesses,
            pattern: self.name,
            start: self.start,
            end: self.end,
            captures: self.components,
            graph_bindings: self.raw.graph_bindings,
            interpretations: self.raw.interpretations,
            lexical: self.raw.lexical,
        }
    }
}

/// Borrowed view over either a raw [`Match`] or a [`PublishedRecord`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordView<'a> {
    pub witnesses: &'a [crate::fsm::Witness],
    /// Published pattern name after `output_name`.
    pub pattern: &'a str,
    /// Authored definition name before `output_name`, used for policy lookups.
    pub definition: &'a str,
    /// Published span start.
    pub start: usize,
    /// Published span end.
    pub end: usize,
    /// Surviving captures under policy, or raw captures in raw mode.
    pub captures: &'a [Capture],
    /// Enhanced graph assignments (unchanged by span rewrites).
    pub graph_bindings: &'a [crate::fsm::GraphBinding],
    pub interpretations: &'a [crate::fsm::Interpretation],
    /// Rendered unit string; `None` unless `join` ran.
    pub unit: Option<&'a str>,
    /// Projected key; `None` when undeclared or unprojectable.
    pub key: Option<&'a [ProjectedKeyField]>,
    /// Lexicon-only typed key.
    pub lexical_key: Option<&'a [LexicalProjectedKeyField]>,
    /// Authored lexical identity and the projections that recognized it.
    pub lexical: Option<&'a crate::fsm::LexicalMatch>,
    /// Per-instance annotations.
    pub tags: &'a [(CompactString, String)],
}

impl<'a> RecordView<'a> {
    /// The view of a canonical match, which derived nothing.
    #[must_use]
    pub fn raw(matched: &'a Match) -> Self {
        Self {
            pattern: matched.pattern.as_str(),
            definition: matched.pattern.as_str(),
            start: matched.start,
            end: matched.end,
            captures: &matched.captures,
            witnesses: &matched.witnesses,
            graph_bindings: &matched.graph_bindings,
            unit: None,
            key: None,
            lexical_key: None,
            interpretations: &matched.interpretations,
            lexical: matched.lexical.as_deref(),
            tags: &[],
        }
    }

    /// The view of a published record, derived fields included.
    #[must_use]
    pub fn published(record: &'a PublishedRecord) -> Self {
        Self {
            pattern: record.name.as_str(),
            definition: record.raw.pattern.as_str(),
            start: record.start,
            end: record.end,
            captures: &record.components,
            witnesses: &record.raw.witnesses,
            graph_bindings: &record.raw.graph_bindings,
            unit: record.unit.as_deref(),
            key: record.key.as_deref(),
            lexical_key: record.lexical_key.as_deref(),
            interpretations: &record.raw.interpretations,
            lexical: record.raw.lexical.as_deref(),
            tags: &record.tags,
        }
    }
}

/// The field of a record that `ling summarize` groups it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupBy {
    Key,
    LexicalKey,
    Unit,
    Term,
    Surface,
}

impl RecordView<'_> {
    /// What the record groups by under `policy`: the key its definition
    /// declares, else its rendered unit, else its lexicon term, else its
    /// matched surface. `None` when it declares a key that was not projected.
    #[must_use]
    pub fn group_by(&self, policy: &CatalogPolicy) -> Option<GroupBy> {
        if policy
            .get(self.definition)
            .is_some_and(|entry| !entry.key.is_empty())
        {
            return if self.key.is_some() {
                Some(GroupBy::Key)
            } else if self.lexical_key.is_some() {
                Some(GroupBy::LexicalKey)
            } else {
                None
            };
        }
        Some(if self.unit.is_some() {
            GroupBy::Unit
        } else if self.lexical.is_some() {
            GroupBy::Term
        } else {
            GroupBy::Surface
        })
    }
}

fn narrow_to_span(
    components: &mut Box<[Capture]>,
    overrides: &mut Vec<(usize, String)>,
    start: usize,
    end: usize,
    stats: &mut PolicyStats,
) {
    let kept: Vec<Capture> = components
        .iter()
        .filter(|capture| capture.start >= start && capture.end <= end)
        .cloned()
        .collect();
    stats.captures_dropped += (components.len() - kept.len()) as u64;
    *components = kept.into_boxed_slice();
    overrides.retain(|(index, _)| (start..end).contains(index));
}

#[derive(Clone, Copy)]
enum TransformTarget {
    Record,
    Capture(usize),
}

impl TransformTarget {
    fn span(self, record: &PublishedRecord) -> (usize, usize) {
        match self {
            Self::Record => (record.start, record.end),
            Self::Capture(index) => {
                let capture = &record.components[index];
                (capture.start, capture.end)
            }
        }
    }
}

fn narrow(
    target: TransformTarget,
    record: &mut PublishedRecord,
    start: usize,
    end: usize,
    stats: &mut PolicyStats,
) {
    let (previous_start, previous_end) = target.span(record);
    if (start, end) == (previous_start, previous_end) {
        return;
    }
    match target {
        TransformTarget::Record => {
            record.start = start;
            record.end = end;
            narrow_to_span(
                &mut record.components,
                &mut record.overrides,
                start,
                end,
                stats,
            );
        }
        TransformTarget::Capture(index) => {
            record.components[index].start = start;
            record.components[index].end = end;
            record.overrides.retain(|(at, _)| {
                !((previous_start..start).contains(at) || (end..previous_end).contains(at))
            });
        }
    }
}

fn render<S: TokenSequence + ?Sized>(
    record: &PublishedRecord,
    tokens: &S,
    start: usize,
    end: usize,
) -> String {
    let mut rendered = String::new();
    for index in start..end {
        if let Some((_, substituted)) = record.overrides.iter().find(|(at, _)| *at == index) {
            rendered.push_str(substituted);
        } else if let Some(text) = tokens.scalar_key(index, unit_surface()) {
            rendered.push_str(text);
        }
    }
    rendered
}

/// Applies `policy.transform` once in declaration order against current record
/// state, then projects `key:` and `tags:`.
pub(crate) fn apply_transforms<S: TokenSequence + ?Sized>(
    policy: &PatternPolicy,
    record: &mut PublishedRecord,
    tokens: &S,
    stats: &mut PolicyStats,
) {
    for step in &policy.transform {
        let target = match &step.scope {
            None => TransformTarget::Record,
            Some(name) => {
                let Some(index) = record
                    .components
                    .iter()
                    .position(|capture| capture_operand(capture, name))
                else {
                    continue;
                };
                TransformTarget::Capture(index)
            }
        };
        let (span_start, span_end) = target.span(record);
        match &step.op {
            TransformOp::DropEdge {
                leading,
                drop,
                keep,
            } => {
                let (mut start, mut end) = (span_start, span_end);
                while start < end {
                    let index = if *leading { start } else { end - 1 };
                    let Some(token) = SequenceToken::new(tokens, index) else {
                        break;
                    };
                    if !drop.matches(&token)
                        || keep.as_ref().is_some_and(|keep| keep.matches(&token))
                    {
                        break;
                    }
                    if *leading {
                        start += 1;
                    } else {
                        end -= 1;
                    }
                }
                narrow(target, record, start, end, stats);
            }
            TransformOp::TruncateBefore { stop } => {
                let cut = (span_start..span_end).find(|&index| {
                    SequenceToken::new(tokens, index).is_some_and(|token| stop.matches(&token))
                });
                if let Some(cut) = cut {
                    narrow(target, record, span_start, cut, stats);
                }
            }
            TransformOp::Substitute {
                target: edge,
                attr,
                table,
            } => {
                if span_start >= span_end {
                    continue;
                }
                let index = match edge {
                    SubstituteTarget::First => span_start,
                    SubstituteTarget::Last => span_end - 1,
                };
                if let Some(value) = tokens.scalar_key(index, attr) {
                    let substituted = table
                        .iter()
                        .find(|(from, _)| from == value)
                        .map_or_else(|| value.to_string(), |(_, to)| to.clone());
                    record.overrides.retain(|(at, _)| *at != index);
                    record.overrides.push((index, substituted));
                }
            }
            TransformOp::Join => {
                record.unit = Some(render(record, tokens, span_start, span_end));
            }
        }
    }

    if !policy.key.is_empty() {
        if record.raw.lexical.is_some() {
            record.lexical_key = project_lexical_key_fields(&policy.key, &record.raw, tokens);
        } else {
            record.key = project_key_fields(
                &policy.key,
                record.start..record.end,
                &record.components,
                &record.raw.graph_bindings,
                &record.overrides,
                tokens,
            );
        }
        if record.key.is_none() && record.lexical_key.is_none() {
            stats.records_unkeyed += 1;
        }
    }

    for (name, source) in &policy.tags {
        if let Some(value) = project_tag(source, &record.components, tokens) {
            record.tags.push((name.clone(), value));
        }
    }
}

/// Attribute rendered by `join` for tokens without a `substitute` override.
pub(crate) fn unit_surface() -> &'static AttributeKey {
    static FORM: std::sync::LazyLock<AttributeKey> =
        std::sync::LazyLock::new(|| AttributeKey::new("text").expect("form is canonical"));
    &FORM
}

fn capture_operand(capture: &Capture, name: &str) -> bool {
    capture.path == name || capture.name == name
}

fn project_tag<S: TokenSequence + ?Sized>(
    source: &TagSource,
    components: &[Capture],
    tokens: &S,
) -> Option<String> {
    match source {
        TagSource::Static(value) => Some(value.clone()),
        TagSource::CapturePresence(mapping) => {
            // Emit only when exactly one mapped capture is present; zero or
            // multiple matches omit the tag.
            let mut present = mapping.iter().filter(|(capture, _)| {
                components
                    .iter()
                    .any(|found| capture_operand(found, capture))
            });
            let (_, value) = present.next()?;
            present.next().is_none().then(|| value.clone())
        }
        TagSource::Projection { capture, attr } => {
            let found = components
                .iter()
                .find(|found| capture_operand(found, capture))?;
            Some(tokens.scalar_key(found.start, attr)?.to_string())
        }
    }
}

/// Applies `policy` to one sentence's canonical matches and returns the
/// surviving spans and published names in input relative order.
///
/// Evaluation order: strip synthesized evidence, run the policy program on raw
/// spans, run record transforms, then apply `output_name`. Use
/// [`apply_policy_records`] to retain derived fields (`unit`, `key`, `tags`),
/// per-operation [`ProgramStats`], or a [`PolicyTrace`](crate::fsm::policy_trace::PolicyTrace).
///
/// # Errors
///
/// Returns [`AnchorResolutionError`] if an `admit` references an anchor that
/// `anchors` cannot resolve.
pub fn apply_policy<S: TokenSequence + ?Sized>(
    policy: &CatalogPolicy,
    matches: &[Match],
    tokens: &S,
    anchors: &AnchorPositions,
    stats: &mut PolicyStats,
) -> Result<Vec<Match>, AnchorResolutionError> {
    let mut program = ProgramStats::for_program(policy.program());
    Ok(
        apply_policy_records(policy, matches, tokens, anchors, stats, &mut program, None)?
            .into_iter()
            .map(PublishedRecord::into_match)
            .collect(),
    )
}

/// Applies `policy` to one sentence's canonical matches and returns complete
/// [`PublishedRecord`] values in input relative order.
///
/// `anchors` must come from [`crate::fsm::CompiledCatalog::anchor_positions`]
/// for the same catalog.
///
/// # Errors
///
/// Returns [`AnchorResolutionError`] before updating `stats` or `program` if
/// any `admit` references an anchor that `anchors` cannot resolve.
pub fn apply_policy_records<S: TokenSequence + ?Sized>(
    policy: &CatalogPolicy,
    matches: &[Match],
    tokens: &S,
    anchors: &AnchorPositions,
    stats: &mut PolicyStats,
    program: &mut ProgramStats,
    trace: Option<&mut crate::fsm::policy_trace::PolicyTrace>,
) -> Result<Vec<PublishedRecord>, AnchorResolutionError> {
    publish_candidates(
        policy,
        Cow::Borrowed(matches),
        tokens,
        anchors,
        stats,
        program,
        trace,
    )
}

pub(crate) fn publish_candidates<S: TokenSequence + ?Sized>(
    policy: &CatalogPolicy,
    candidates: Cow<'_, [Match]>,
    tokens: &S,
    anchors: &AnchorPositions,
    stats: &mut PolicyStats,
    program: &mut ProgramStats,
    trace: Option<&mut crate::fsm::policy_trace::PolicyTrace>,
) -> Result<Vec<PublishedRecord>, AnchorResolutionError> {
    let matches = candidates.as_ref();
    let sentence_len = tokens.len();
    // Strip hidden emitters from publication while keeping them in `matches`
    // for policy-program operand lookups.
    let surviving: Vec<usize> = (0..matches.len())
        .filter(|&index| !is_hidden(&matches[index].pattern))
        .collect();

    // Resolve all referenced anchors before running the program so any error
    // returns before `stats` or `program` changes.
    let mut resolved: BTreeMap<&str, usize> = BTreeMap::new();
    if policy.program_names_an_anchor() {
        for op in &policy.program().ops {
            let crate::fsm::policy_program::BoundOp::Admit { anchor, .. } = op else {
                continue;
            };
            if anchor == SENTENCE_END_ANCHOR {
                resolved.insert(SENTENCE_END_ANCHOR, sentence_len);
                continue;
            }
            resolve_anchor(&mut resolved, anchors, policy, anchor)?;
        }
    }

    let (mut surviving, narrowed) = if policy.program().ops.is_empty() {
        (surviving, BTreeMap::new())
    } else {
        run_policy_program(policy, matches, &resolved, surviving, program, trace)
    };
    if policy.has_selection() {
        surviving
            .retain(|&index| policy.selects_name(policy.published_name(&matches[index].pattern)));
    }

    // Apply transforms before `output_name` so per-definition policy lookups
    // use the authored name.
    let mut shape = |index: usize, raw: Match| {
        let rewritten = narrowed.get(&index).copied();
        let (start, end) = rewritten.unwrap_or((raw.start, raw.end));
        let components = if rewritten.is_some() {
            raw.captures
                .iter()
                .filter(|capture| start <= capture.start && capture.end <= end)
                .cloned()
                .collect()
        } else {
            raw.captures.clone()
        };
        #[cfg(feature = "bench-instrumentation")]
        pipeline_work::add(Counter::PolicyComponentsCloned, components.len());
        let mut record = PublishedRecord {
            start,
            end,
            name: raw.pattern.clone(),
            components,
            unit: None,
            key: None,
            lexical_key: None,
            tags: Vec::new(),
            overrides: Vec::new(),
            raw,
        };
        if let Some(entry) = policy.get(&record.name) {
            apply_transforms(entry, &mut record, tokens, stats);
            if let Some(published) = &entry.output_name {
                record.name = published.clone();
            }
        }
        record
    };
    #[cfg(feature = "bench-instrumentation")]
    pipeline_work::add(
        match &candidates {
            Cow::Borrowed(_) => Counter::PolicyMatchesCloned,
            Cow::Owned(_) => Counter::PolicyMatchesMoved,
        },
        surviving.len(),
    );
    Ok(match candidates {
        Cow::Borrowed(matches) => surviving
            .into_iter()
            .map(|index| shape(index, matches[index].clone()))
            .collect(),
        Cow::Owned(matches) => {
            // The policy program returns strictly increasing raw indices. Advance
            // once through the input, dropping gaps without copying any evidence.
            let mut remaining = matches.into_iter();
            let mut next = 0;
            surviving
                .into_iter()
                .map(|index| {
                    let raw = remaining
                        .nth(index - next)
                        .expect("survivor belongs to this sentence");
                    next = index + 1;
                    shape(index, raw)
                })
                .collect()
        }
    })
}

fn run_policy_program(
    policy: &CatalogPolicy,
    matches: &[Match],
    anchors: &BTreeMap<&str, usize>,
    surviving: Vec<usize>,
    stats: &mut ProgramStats,
    trace: Option<&mut crate::fsm::policy_trace::PolicyTrace>,
) -> (Vec<usize>, BTreeMap<usize, (usize, usize)>) {
    use crate::fsm::policy_engine::{Candidate, ExecContext, definition_of};
    use crate::fsm::policy_program::{DefId, RawId};

    let domain = policy.definitions();
    let resolve = |name: &str| definition_of(name, domain, &policy.hidden);
    let priority_of = |id: DefId| policy.get(domain.name(id)).map_or(0, PatternPolicy::order);
    let context = ExecContext {
        groups: policy.group_index(),
        definition_of: &resolve,
        is_pattern: &|id| domain.is_pattern(id),
        priority_of: &priority_of,
        anchors,
    };

    // Records from definitions unknown to this catalog pass through untouched.
    let mut candidates = Vec::with_capacity(surviving.len());
    let mut foreign = Vec::new();
    for &index in &surviving {
        match resolve(&matches[index].pattern) {
            Some(definition) => candidates.push(Candidate {
                raw: RawId(index),
                definition,
                public_start: matches[index].start,
                public_end: matches[index].end,
            }),
            None => foreign.push(index),
        }
    }

    let survivors = crate::fsm::policy_engine::run_program(
        &policy.program().ops,
        matches,
        candidates,
        &context,
        stats,
        trace,
    );

    let mut narrowed = BTreeMap::new();
    let mut kept: Vec<usize> = Vec::with_capacity(survivors.len() + foreign.len());
    for candidate in &survivors {
        let index = candidate.raw.index();
        kept.push(index);
        let raw = &matches[index];
        if (candidate.public_start, candidate.public_end) != (raw.start, raw.end) {
            narrowed.insert(index, (candidate.public_start, candidate.public_end));
        }
    }
    if !foreign.is_empty() {
        kept.extend(foreign);
        kept.sort_unstable();
    }
    (kept, narrowed)
}

fn resolve_anchor<'policy>(
    resolved: &mut BTreeMap<&'policy str, usize>,
    anchors: &AnchorPositions,
    policy: &CatalogPolicy,
    name: &'policy str,
) -> Result<(), AnchorResolutionError> {
    if resolved.contains_key(name) {
        return Ok(());
    }
    let position =
        anchors
            .get(name, &policy.anchor_digest)
            .map_err(|cause| AnchorResolutionError {
                anchor: CompactString::new(name),
                cause,
            })?;
    resolved.insert(name, position);
    Ok(())
}

/// Returns whether `name` matches `tree-sitter-lingrep`'s identifier syntax
/// for a `%name` group reference (verified against grammar revision `a4f113f7`).
pub(crate) fn is_group_reference_spelling(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_alphabetic() || first == '_')
        && chars.all(|character| character.is_alphanumeric() || character == '_')
}

/// Returns whether `a` and `b` are within Levenshtein edit distance 1 in
/// Unicode scalar values (`char`s).
#[must_use]
pub(crate) fn levenshtein_at_most_one(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (long, short) = if a.len() >= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    if long.len() - short.len() > 1 {
        return false;
    }

    let mut long_index = 0;
    let mut short_index = 0;
    let mut edits = 0usize;
    while long_index < long.len() && short_index < short.len() {
        if long[long_index] == short[short_index] {
            long_index += 1;
            short_index += 1;
            continue;
        }
        edits += 1;
        long_index += 1;
        if long.len() == short.len() {
            short_index += 1;
        }
    }
    edits + (long.len() - long_index) + (short.len() - short_index) <= 1
}

/// Catalog-level metadata key declaring a derived sentence anchor.
pub const ANCHOR_KEY: &str = "anchor";

/// Built-in anchor name referring to the raw sentence end (`tokens.len()`).
///
/// Declaring an anchor with this name is a compile error.
pub const SENTENCE_END_ANCHOR: &str = "sentence_end";

/// Metadata key carrying an `exclude` fragment's [`NestingClaim`].
pub const MAX_NESTING_KEY: &str = "max_nesting";

/// Returns whether the compiler defines this key's schema, excluding authored example keys.
#[must_use]
pub fn compiler_owned_key(key: &str) -> bool {
    POLICY_KEYS.contains(&key)
        || matches!(
            key,
            ANCHOR_KEY | MAX_NESTING_KEY | "skip" | "within_span" | "span_dependency"
        )
}

/// Returns the first recognized key within edit distance 1 of `key`, checking
/// [`POLICY_KEYS`] before [`ANCHOR_KEY`] and [`MAX_NESTING_KEY`].
#[must_use]
pub(crate) fn suggest_policy_key(key: &str) -> Option<&'static str> {
    POLICY_KEYS
        .iter()
        .copied()
        .chain([ANCHOR_KEY, MAX_NESTING_KEY])
        .find(|candidate| levenshtein_at_most_one(key, candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_publication_moves_surviving_evidence_and_preserves_policy_decisions() {
        use crate::fsm::{
            GraphBinding, LexicalMatch, PatternSource, compile_catalog, policy_trace::PolicyTrace,
        };
        use crate::token_match::TokenInfo;
        let compiled = compile_catalog(
            PatternSource::named(
                "policy.lx",
                r#"
skip := [text=a].
output_name: "published"
body := first:[text=b] last:[text=c].
fragment TAIL := [text=c].
keep := [text=c].
policy
  admit @skip terminal: {exact: true, anchor: sentence_end}.
  detach @body with: @TAIL, relation: at_end, evidence: raw.
end
"#,
            ),
            Default::default(),
        )
        .unwrap();
        let matcher = &compiled.matcher;
        let policy = matcher.catalog_policy();
        let tokens = ["a", "b", "c"].map(|text| TokenInfo::default().with_orth(text));
        let mut matches = matcher.try_find_matches(&tokens).unwrap();
        let body = matches.iter_mut().find(|m| m.pattern == "body").unwrap();
        body.graph_bindings = Box::new([GraphBinding::Count {
            name: "total".into(),
            value: Some(7),
        }]);
        body.lexical = Some(Box::new(LexicalMatch {
            term: "bc".into(),
            matched_by: Box::new([]),
        }));
        let evidence = body.graph_bindings.as_ptr();
        let anchors = matcher.anchor_positions(&tokens);
        let mut expected_stats = PolicyStats::default();
        let mut expected_program = ProgramStats::for_program(policy.program());
        expected_program.enable_drop_counts();
        let mut expected_trace = PolicyTrace::with_capacity(8);
        let mut stats = expected_stats;
        let mut program = expected_program.clone();
        let mut trace = expected_trace.clone();
        let expected = apply_policy_records(
            policy,
            &matches,
            &tokens,
            &anchors,
            &mut expected_stats,
            &mut expected_program,
            Some(&mut expected_trace),
        )
        .unwrap();
        assert_eq!(expected.len(), 2);
        assert_eq!(expected[0].name, "published");
        assert_eq!(expected[0].components.len(), 1);
        assert_eq!(expected[1].name, "keep");
        let actual = publish_candidates(
            policy,
            Cow::Owned(matches),
            &tokens,
            &anchors,
            &mut stats,
            &mut program,
            Some(&mut trace),
        )
        .unwrap();
        assert_eq!(actual, expected);
        assert_eq!(stats, expected_stats);
        assert_eq!(program, expected_program);
        assert_eq!(trace, expected_trace);
        assert_eq!(actual[0].raw.graph_bindings.as_ptr(), evidence);
    }

    #[test]
    fn a_record_groups_by_its_declared_key_else_unit_else_term_else_surface() {
        let policy = CatalogPolicy::from_parts(CatalogPolicyParts {
            entries: IndexMap::from([(
                CompactString::new("keyed"),
                PatternPolicy {
                    key: vec![KeyProjection::match_attribute(
                        AttributeKey::new("lemma").expect("key"),
                    )],
                    ..PatternPolicy::default()
                },
            )]),
            ..CatalogPolicyParts::default()
        });
        let key = [ProjectedKeyField {
            name: CompactString::new("lemma"),
            value: "x".into(),
        }];
        let lexical = crate::fsm::LexicalMatch {
            term: CompactString::new("t"),
            matched_by: Box::new([]),
        };
        let record = |definition, key, unit, lexical| RecordView {
            witnesses: &[],
            interpretations: &[],
            pattern: definition,
            definition,
            start: 0,
            end: 1,
            captures: &[],
            graph_bindings: &[],
            unit,
            key,
            lexical_key: None,
            lexical,
            tags: &[],
        };
        for (definition, key, unit, term, expected) in [
            ("keyed", Some(&key[..]), Some("u"), true, Some(GroupBy::Key)),
            ("keyed", None, Some("u"), true, None),
            (
                "plain",
                Some(&key[..]),
                Some("u"),
                true,
                Some(GroupBy::Unit),
            ),
            ("plain", None, None, true, Some(GroupBy::Term)),
            ("plain", None, None, false, Some(GroupBy::Surface)),
        ] {
            let view = record(definition, key, unit, term.then_some(&lexical));
            assert_eq!(
                view.group_by(&policy),
                expected,
                "{definition} {key:?} {unit:?} {term}"
            );
        }
    }

    #[test]
    fn one_edit_covers_substitution_insertion_and_deletion() {
        assert!(levenshtein_at_most_one("terminal", "terminal"));
        assert!(levenshtein_at_most_one("terminal", "termanal")); // substitution
        assert!(levenshtein_at_most_one("terminal", "termminal")); // insertion
        assert!(levenshtein_at_most_one("terminal", "termnal")); // deletion
    }

    fn reference_distance(a: &str, b: &str) -> usize {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        let mut previous: Vec<usize> = (0..=b.len()).collect();
        let mut current = vec![0usize; b.len() + 1];
        for (i, left) in a.iter().enumerate() {
            current[0] = i + 1;
            for (j, right) in b.iter().enumerate() {
                let substitution = previous[j] + usize::from(left != right);
                current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
            }
            std::mem::swap(&mut previous, &mut current);
        }
        previous[b.len()]
    }

    #[test]
    fn the_one_edit_walk_matches_full_levenshtein_exhaustively() {
        let mut words = vec![String::new()];
        let mut frontier = vec![String::new()];
        for _ in 0..4 {
            let mut next = Vec::new();
            for word in &frontier {
                for letter in ['a', 'b', 'c'] {
                    let mut grown = word.clone();
                    grown.push(letter);
                    next.push(grown);
                }
            }
            words.extend(next.iter().cloned());
            frontier = next;
        }
        assert_eq!(words.len(), 121);

        for left in &words {
            for right in &words {
                assert_eq!(
                    levenshtein_at_most_one(left, right),
                    reference_distance(left, right) <= 1,
                    "mismatch on {left:?} vs {right:?} (distance {})",
                    reference_distance(left, right)
                );
            }
        }
    }

    #[test]
    fn two_edits_are_not_one_edit() {
        assert!(!levenshtein_at_most_one("terminal", "termanl"));
        assert!(!levenshtein_at_most_one("terminal", "terminal_only"));
        assert!(!levenshtein_at_most_one("output_name", "mapping_note"));
    }

    #[test]
    fn distance_is_measured_in_characters_not_bytes() {
        assert!(levenshtein_at_most_one("出力名", "出力語"));
        assert!(!levenshtein_at_most_one("出力名", "名前語"));
    }

    #[test]
    fn the_real_catalog_keys_are_not_mistaken_for_typos() {
        for key in [
            "status",
            "source",
            "role",
            "category",
            "examples",
            "layer",
            "split_trailing_copula",
            "subcategory",
            "type",
            "meidai",
            "s0_requires_upper_layer",
            "terminal_only",
            "s0_always_keep",
            "mapping_note",
            "counterexamples",
        ] {
            assert_eq!(
                suggest_policy_key(key),
                None,
                "`{key}` is a real catalog key and must not be reported as a typo"
            );
        }
    }

    #[test]
    fn a_near_miss_of_a_recognized_key_is_suggested() {
        assert_eq!(suggest_policy_key("output_namme"), Some("output_name"));
        assert_eq!(suggest_policy_key("priority_ordr"), Some("priority_order"));
    }

    #[test]
    fn terminal_admits_by_distance_from_the_anchor() {
        assert!(Terminal::Exact.admits(5, 5));
        assert!(!Terminal::Exact.admits(4, 5));
        assert!(Terminal::Within(0).admits(5, 5));
        assert!(!Terminal::Within(0).admits(4, 5)); // `Within(0)` is `Exact`
        assert!(Terminal::Within(1).admits(4, 5));
        assert!(!Terminal::Within(1).admits(3, 5));
    }

    #[test]
    fn admits_rejects_a_record_ending_past_the_anchor() {
        assert!(!Terminal::Exact.admits(5, 3));
        assert!(!Terminal::Within(0).admits(5, 3));
        assert!(!Terminal::Within(2).admits(5, 3));
        assert!(!Terminal::Within(64).admits(5, 3));
    }

    proptest::proptest! {
        #[test]
        fn one_sided_and_clamped_admission_match_below_the_raw_end(
            end in 0usize..64,
            slack in 0usize..8,
            allowed in 0u32..16,
        ) {
            let sentence_len = end + slack;
            let clamped_exact = sentence_len.saturating_sub(end) == 0;
            let clamped_within = sentence_len.saturating_sub(end) <= allowed as usize;
            proptest::prop_assert_eq!(Terminal::Exact.admits(end, sentence_len), clamped_exact);
            proptest::prop_assert_eq!(
                Terminal::Within(allowed).admits(end, sentence_len),
                clamped_within
            );
        }
    }

    #[test]
    fn an_empty_policy_is_recognizable_as_empty() {
        assert!(PatternPolicy::default().is_empty());
        assert!(
            !PatternPolicy {
                priority_order: Some(1),
                ..PatternPolicy::default()
            }
            .is_empty()
        );
        assert_eq!(PatternPolicy::default().order(), 0);
    }

    #[test]
    fn a_catalog_with_no_entries_declares_nothing() {
        assert!(!CatalogPolicy::default().declared());
    }
}
