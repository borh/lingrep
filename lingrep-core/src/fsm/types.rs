use crate::token_match::{AttributeKey, TokenAttributeIndex};
use compact_str::CompactString;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Display};
use std::hash::Hash;
use std::sync::Arc;

use crate::corpus::conllu::EnhancedNodeId;

/// One observable named capture within a successful lingrep patterns match.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub struct Capture {
    /// Authored capture name.
    pub name: CompactString,
    /// Hygienic display path, including fragment expansion occurrences.
    pub path: CompactString,
    /// Inclusive token start.
    pub start: usize,
    /// Exclusive token end.
    pub end: usize,
}

/// A joint assignment of analytical roles within one canonical match.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Interpretation {
    pub roles: Box<[RoleOccurrence]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub classification: BTreeMap<CompactString, Box<[AnalyticalValue]>>,
}

/// One occurrence in raw, sentence-relative token coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct RoleOccurrence {
    pub role: CompactString,
    pub start: usize,
    pub end: usize,
    pub labels: BTreeMap<CompactString, AnalyticalValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AnalyticalValue {
    String(CompactString),
    Boolean(bool),
    Integer(i64),
}

impl Display for AnalyticalValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String(text) => f.write_str(text),
            Self::Boolean(value) => Display::fmt(value, f),
            Self::Integer(value) => Display::fmt(value, f),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WitnessKind {
    Branch,
    Inclusion,
    Assertion,
    Variable,
    Path,
    Iteration,
    Capture,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Witness {
    pub source_span: std::ops::Range<u32>,
    pub context_before: usize,
    pub context_after: usize,
    pub kind: WitnessKind,
    pub name: CompactString,
    pub site: CompactString,
    pub start: usize,
    pub end: usize,
    pub value: Option<CompactString>,
}

/// A basic tree edge with zero-based sentence token indices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasicDependency {
    pub head: usize,
    pub dependent: usize,
    pub relation: CompactString,
}

/// A pattern match over the half-open token range `start..end`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Match {
    pub witnesses: Box<[Witness]>,
    /// Name of the pattern that matched.
    pub pattern: CompactString,
    /// Inclusive first token index.
    pub start: usize,
    /// Exclusive end token index (one past the last token).
    pub end: usize,
    /// Canonically ordered named subspans participating in this match.
    pub captures: Box<[Capture]>,
    /// Enhanced graph nodes and edges bound by this assignment, in canonical
    /// binding-kind/name order. Empty for ordinary sequence-only matches.
    pub graph_bindings: Box<[GraphBinding]>,
    /// Distinct joint assignments requested by this definition.
    pub interpretations: Box<[Interpretation]>,
    /// Authored lexical identity when this record came from an inline lexicon.
    pub lexical: Option<Box<LexicalMatch>>,
}

/// One scalar value carried by a bound enhanced graph node.
///
/// The complete CoNLL-U scalar projection is retained so `key:` can read an
/// empty node after matching without keeping the sentence graph alive through
/// publication. String-set attributes are evaluated only in predicates.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub struct GraphNodeAttribute {
    pub name: AttributeKey,
    pub value: CompactString,
}

/// Value of one occurrence-level measurement. A mean retains its exact sum and denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Measurement {
    Number {
        sum: u64,
        count: std::num::NonZeroU64,
    },
    Empty,
    Unavailable,
    InvalidTree,
}

impl Measurement {
    #[must_use]
    pub fn number(self) -> Option<f64> {
        match self {
            Self::Number { sum, count } => Some(sum as f64 / count.get() as f64),
            _ => None,
        }
    }

    #[must_use]
    pub fn status(self) -> &'static str {
        match self {
            Self::Number { .. } => "ok",
            Self::Empty => "empty",
            Self::Unavailable => "unavailable",
            Self::InvalidTree => "invalid_tree",
        }
    }
}

/// A named graph assignment, dependent count or occurrence measurement.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum GraphBinding {
    Measure {
        name: CompactString,
        value: Measurement,
    },
    Node {
        name: CompactString,
        node: EnhancedNodeId,
        attributes: Box<[GraphNodeAttribute]>,
    },
    Edge {
        name: CompactString,
        head: EnhancedNodeId,
        dependent: EnhancedNodeId,
        relation: CompactString,
    },
    Count {
        name: CompactString,
        value: Option<usize>,
    },
    Document {
        name: CompactString,
        value: Box<crate::corpus::document_relations::DocumentBinding>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("enhanced graph has {actual_words} words, but the token sequence has {expected_words}")]
pub struct EnhancedGraphExecutionError {
    pub expected_words: usize,
    pub actual_words: usize,
}

pub(crate) fn is_relation_feature_name(name: &str) -> bool {
    let mut chars = name.bytes();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

pub(crate) fn split_deep_relation(relation: &str) -> Option<(&str, Option<&str>)> {
    if relation.is_empty() || relation == "_" {
        return None;
    }
    match relation.split_once('@') {
        Some((stem, feature)) if !stem.is_empty() && is_relation_feature_name(feature) => {
            Some((stem, Some(feature)))
        }
        Some(_) => None,
        None => Some((relation, None)),
    }
}

impl GraphBinding {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Node { name, .. }
            | Self::Edge { name, .. }
            | Self::Count { name, .. }
            | Self::Measure { name, .. }
            | Self::Document { name, .. } => name,
        }
    }

    #[must_use]
    pub fn scalar(&self, attribute: &AttributeKey) -> Option<&str> {
        match self {
            Self::Node { attributes, .. } => attributes
                .iter()
                .find(|value| value.name == *attribute)
                .map(|value| value.value.as_str()),
            Self::Edge { relation, .. } if attribute.as_str() == "dep.rel" => Some(relation),
            Self::Edge { .. }
            | Self::Count { .. }
            | Self::Measure { .. }
            | Self::Document { .. } => None,
        }
    }
}

/// Lexicon-specific identity attached only to lexical occurrences.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub struct LexicalMatch {
    pub term: CompactString,
    pub matched_by: Box<[AttributeKey]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum AttrValueType {
    Single(CompactString),
    OneOf(Arc<[CompactString]>),
    NotIn(Arc<[CompactString]>),
    /// Membership in a schema-declared string-set value.
    SetHas(CompactString),
    /// Nonempty intersection with a schema-declared string-set value.
    SetHasAny(Arc<[CompactString]>),
    /// Present-set membership negation.
    SetNotHas(CompactString),
    /// Present-set intersection negation.
    SetNotHasAny(Arc<[CompactString]>),
    /// Substring containment against a literal needle (`~ ない`).
    Contains(CompactString),
    /// Negated substring containment (`!~ ない`).
    NotContains(CompactString),
    /// A regex predicate. Supply a plain `Regex::new` value: `CompiledCatalog`
    /// evaluates an ID-indexed per-thread `Regex::new(as_str())` clone and has
    /// no fallback that preserves non-default `RegexBuilder` options.
    #[serde(with = "serde_regex")]
    Regex(regex::Regex),
    /// Negated regex search (`!~ /…/`).
    #[serde(with = "serde_regex")]
    NotRegex(regex::Regex),
}

impl AttrValueType {
    pub(crate) fn matches_scalar(&self, actual: &str) -> bool {
        match self {
            AttrValueType::Single(expected) => actual == expected,
            AttrValueType::OneOf(expected) => expected.iter().any(|candidate| candidate == actual),
            AttrValueType::NotIn(excluded) => excluded.iter().all(|candidate| candidate != actual),
            AttrValueType::Contains(needle) => actual.contains(needle.as_str()),
            AttrValueType::NotContains(needle) => !actual.contains(needle.as_str()),
            AttrValueType::Regex(regex) => regex.is_match(actual),
            AttrValueType::NotRegex(regex) => !regex.is_match(actual),
            Self::SetHas(_) | Self::SetNotHas(_) | Self::SetHasAny(_) | Self::SetNotHasAny(_) => {
                false
            }
        }
    }

    pub(crate) fn owned_bytes(&self) -> Option<usize> {
        Some(match self {
            AttrValueType::Single(value)
            | AttrValueType::SetHas(value)
            | AttrValueType::SetNotHas(value)
            | AttrValueType::Contains(value)
            | AttrValueType::NotContains(value) => value.len(),
            AttrValueType::OneOf(values)
            | AttrValueType::NotIn(values)
            | AttrValueType::SetHasAny(values)
            | AttrValueType::SetNotHasAny(values) => values.iter().try_fold(
                values
                    .len()
                    .checked_mul(size_of::<compact_str::CompactString>())?,
                |sum, value| sum.checked_add(value.len()),
            )?,
            AttrValueType::Regex(regex) | AttrValueType::NotRegex(regex) => regex.as_str().len(),
        })
    }

    pub(crate) fn required_kind(&self) -> Option<crate::token_match::AttributeKind> {
        use crate::token_match::AttributeKind;
        match self {
            Self::Single(_) | Self::OneOf(_) | Self::NotIn(_) => Some(AttributeKind::Scalar),
            Self::SetHas(_) | Self::SetHasAny(_) | Self::SetNotHas(_) | Self::SetNotHasAny(_) => {
                Some(AttributeKind::StringSet)
            }
            Self::Contains(_) | Self::NotContains(_) | Self::Regex(_) | Self::NotRegex(_) => None,
        }
    }
}

impl PartialEq for AttrValueType {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Single(l0), Self::Single(r0)) => l0 == r0,
            (Self::OneOf(l0), Self::OneOf(r0)) => l0 == r0,
            (Self::NotIn(l0), Self::NotIn(r0)) => l0 == r0,
            (Self::SetHas(l0), Self::SetHas(r0)) => l0 == r0,
            (Self::SetHasAny(l0), Self::SetHasAny(r0)) => l0 == r0,
            (Self::SetNotHas(l0), Self::SetNotHas(r0)) => l0 == r0,
            (Self::SetNotHasAny(l0), Self::SetNotHasAny(r0)) => l0 == r0,
            (Self::Contains(l0), Self::Contains(r0)) => l0 == r0,
            (Self::NotContains(l0), Self::NotContains(r0)) => l0 == r0,
            (Self::Regex(l0), Self::Regex(r0)) => l0.as_str() == r0.as_str(),
            (Self::NotRegex(l0), Self::NotRegex(r0)) => l0.as_str() == r0.as_str(),
            _ => false,
        }
    }
}

impl Eq for AttrValueType {}

impl PartialOrd for AttrValueType {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AttrValueType {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (AttrValueType::Single(l), AttrValueType::Single(r)) => l.cmp(r),
            (AttrValueType::Single(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::Single(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::OneOf(l), AttrValueType::OneOf(r)) => l.cmp(r),
            (AttrValueType::OneOf(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::OneOf(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::NotIn(l), AttrValueType::NotIn(r)) => l.cmp(r),
            (AttrValueType::NotIn(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::NotIn(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::SetHas(l), AttrValueType::SetHas(r)) => l.cmp(r),
            (AttrValueType::SetHas(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::SetHas(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::SetHasAny(l), AttrValueType::SetHasAny(r)) => l.cmp(r),
            (AttrValueType::SetHasAny(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::SetHasAny(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::SetNotHas(l), AttrValueType::SetNotHas(r)) => l.cmp(r),
            (AttrValueType::SetNotHas(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::SetNotHas(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::SetNotHasAny(l), AttrValueType::SetNotHasAny(r)) => l.cmp(r),
            (AttrValueType::SetNotHasAny(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::SetNotHasAny(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::Contains(l), AttrValueType::Contains(r)) => l.cmp(r),
            (AttrValueType::Contains(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::Contains(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::NotContains(l), AttrValueType::NotContains(r)) => l.cmp(r),
            (AttrValueType::NotContains(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::NotContains(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::Regex(l), AttrValueType::Regex(r)) => l.as_str().cmp(r.as_str()),
            (AttrValueType::Regex(_), _) => std::cmp::Ordering::Less,
            (_, AttrValueType::Regex(_)) => std::cmp::Ordering::Greater,

            (AttrValueType::NotRegex(l), AttrValueType::NotRegex(r)) => l.as_str().cmp(r.as_str()),
        }
    }
}

impl fmt::Display for AttrValueType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AttrValueType::Single(val) => write!(f, "{val}"),
            AttrValueType::OneOf(vals) => write!(f, "OneOf({vals:?})"),
            AttrValueType::NotIn(vals) => write!(f, "NotIn({vals:?})"),
            AttrValueType::SetHas(val) => write!(f, "SetHas({val})"),
            AttrValueType::SetHasAny(vals) => write!(f, "SetHasAny({vals:?})"),
            AttrValueType::SetNotHas(val) => write!(f, "SetNotHas({val})"),
            AttrValueType::SetNotHasAny(vals) => write!(f, "SetNotHasAny({vals:?})"),
            AttrValueType::Contains(val) => write!(f, "Contains({val})"),
            AttrValueType::NotContains(val) => write!(f, "NotContains({val})"),
            AttrValueType::Regex(re) => write!(f, "Regex({re})"),
            AttrValueType::NotRegex(re) => write!(f, "NotRegex({re})"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AttrValue<A = TokenAttributeIndex> {
    pub attr: A,
    pub value: AttrValueType,
    /// Whether this atom is a true complement (`!(attr op value)`).
    ///
    /// Negated operators (`!=`, `not in`, `!~`) evaluate false when the
    /// attribute is absent, whereas a complemented atom evaluates true.
    /// `#[serde(default)]` preserves compatibility with serialized atoms that
    /// omit this field.
    #[serde(default)]
    pub complement: bool,
}

impl<A: PartialEq> PartialEq for AttrValue<A> {
    fn eq(&self, other: &Self) -> bool {
        self.attr == other.attr && self.value == other.value && self.complement == other.complement
    }
}

impl<A: Eq> Eq for AttrValue<A> {}

impl<A: Hash> Hash for AttrValue<A> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.attr.hash(state);
        // Hash the discriminant first so variants carrying equal inner values
        // (such as `Single` and `Contains`) do not collide.
        std::mem::discriminant(&self.value).hash(state);
        match &self.value {
            AttrValueType::Single(s) => s.hash(state),
            AttrValueType::OneOf(v) => v.hash(state),
            AttrValueType::NotIn(v) => v.hash(state),
            AttrValueType::SetHas(s) => s.hash(state),
            AttrValueType::SetHasAny(v) => v.hash(state),
            AttrValueType::SetNotHas(s) => s.hash(state),
            AttrValueType::SetNotHasAny(v) => v.hash(state),
            AttrValueType::Contains(s) => s.hash(state),
            AttrValueType::NotContains(s) => s.hash(state),
            AttrValueType::Regex(re) => re.as_str().hash(state),
            AttrValueType::NotRegex(re) => re.as_str().hash(state),
        }
        // Hash `complement` only when true so uncomplemented atoms keep their
        // existing hash.
        if self.complement {
            state.write_u8(1);
        }
    }
}

/// Analyzer-independent token predicate atom retained by a compiled catalog.
pub(crate) type SymbolicAttrValue = AttrValue<AttributeKey>;

/// Scalar attributes tested by `predicate`. A word that lacks one of them and
/// does not satisfy the predicate leaves a count over the predicate unknown.
/// A string-set attribute is not listed: a word without one holds no member.
pub(crate) fn scalar_attributes(
    predicate: &[SymbolicAttrValue],
) -> impl Iterator<Item = &AttributeKey> {
    predicate
        .iter()
        .filter(|atom| {
            !matches!(
                atom.value,
                AttrValueType::SetHas(_)
                    | AttrValueType::SetHasAny(_)
                    | AttrValueType::SetNotHas(_)
                    | AttrValueType::SetNotHasAny(_)
            )
        })
        .map(|atom| &atom.attr)
}

impl<A: Ord> PartialOrd for AttrValue<A> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<A: Ord> Ord for AttrValue<A> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Order `complement` last so uncomplemented atoms keep their relative order.
        self.attr
            .cmp(&other.attr)
            .then_with(|| self.value.cmp(&other.value))
            .then_with(|| self.complement.cmp(&other.complement))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct TokenSpec {
    pub attrs: Vec<SymbolicAttrValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct AssertionOccurrenceId(u32);

impl AssertionOccurrenceId {
    pub(crate) fn new(value: usize) -> Self {
        Self(u32::try_from(value).expect("assertion occurrence count is compiler-bounded"))
    }

    pub(crate) fn index(self) -> usize {
        usize::try_from(self.0).expect("u32 assertion occurrence IDs fit usize")
    }
}

/// The unit whose neighbouring sentences a `within=` lookaround body may match.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LookaroundScope {
    Document,
    /// A division kind, such as `paragraph` or `section`.
    Division(CompactString),
}

impl LookaroundScope {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Document => "document",
            Self::Division(kind) => kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum PositionAssertion {
    SentenceStart,
    SentenceEnd,
    PreviousToken(Box<[SymbolicAttrValue]>),
    #[doc(hidden)]
    Lookaround(AssertionOccurrenceId),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum TransitionLabel {
    Epsilon,
    Consume(Box<[SymbolicAttrValue]>),
    Assert(PositionAssertion),
}

impl TransitionLabel {
    pub fn epsilon() -> Self {
        Self::Epsilon
    }

    pub fn consume(spec: TokenSpec) -> Self {
        Self::Consume(spec.attrs.into_boxed_slice())
    }

    pub fn assertion(assertion: PositionAssertion) -> Self {
        Self::Assert(assertion)
    }

    /// Attributes referenced by this transition (consuming token test or
    /// previous-token assertion; empty for epsilon and other assertions).
    #[inline]
    pub fn attrs(&self) -> &[SymbolicAttrValue] {
        match self {
            Self::Consume(attrs) => attrs,
            Self::Assert(PositionAssertion::PreviousToken(attrs)) => attrs,
            Self::Epsilon
            | Self::Assert(
                PositionAssertion::SentenceStart
                | PositionAssertion::SentenceEnd
                | PositionAssertion::Lookaround(_),
            ) => &[],
        }
    }
}

impl fmt::Display for TransitionLabel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Epsilon => formatter.write_str("ε"),
            Self::Consume(attrs) => write!(formatter, "Token({attrs:?})"),
            Self::Assert(assertion) => write!(formatter, "assert({assertion:?})"),
        }
    }
}

impl fmt::Display for TokenSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Token({:?})", self.attrs)
    }
}

/// Lowered expression consumed by the NFA state-machine builder.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PatternElement {
    TokenSpec(TokenSpec),
    And(Vec<PatternElement>),
    Or(Vec<PatternElement>),
    Repeat {
        element: Box<PatternElement>,
        min: usize,
        max: Option<usize>,
    },
    Assertion(PositionAssertion),
}

#[derive(Clone, Debug)]
pub struct Pattern {
    pub name: CompactString,
    pub metadata: HashMap<CompactString, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_label_stays_compact_for_dense_machine_cache_density() {
        assert!(
            std::mem::size_of::<TransitionLabel>() <= 24,
            "TransitionLabel grew to {} bytes",
            std::mem::size_of::<TransitionLabel>()
        );
    }
}
