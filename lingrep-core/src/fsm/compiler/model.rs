use super::diagnostic::{Diagnostic, DiagnosticCode, DiagnosticLocation, DiagnosticSeverity};
use crate::corpus::document_relations::{DocumentRelation, MembershipKind, RelationLayer};
use crate::fsm::{AttrValueType, KeyProjection, PositionAssertion, SymbolicAttrValue};
use crate::token_match::AttributeKey;
use compact_str::CompactString;
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

/// A typed conjunction of token-attribute predicates.
pub(crate) type TokenPredicate = Box<[SymbolicAttrValue]>;

/// One attribute test as parsed, before set references resolve.
///
/// A set reference can name a set declared in another document. [`bind`]
/// resolves it against the complete catalog before producing a
/// [`SymbolicAttrValue`].
///
/// [`bind`]: super::bind::bind
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedAttr {
    pub(crate) attr: AttributeKey,
    pub(crate) value: ParsedAttrValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedAttrValue {
    /// Everything an inline operand produces, already final.
    Resolved(AttrValueType),
    LiteralParameter {
        name: CompactString,
        comparison: LiteralComparison,
        span: SourceSpan,
    },
    ValueVariable {
        name: CompactString,
        span: SourceSpan,
    },
    /// `in @NAME` or `not in @NAME`, awaiting the catalog's set table.
    ///
    /// `negated` belongs to the *reference*, not the declaration: one set may
    /// be referenced under both polarities, and both resolve to the same
    /// members.
    Set {
        name: CompactString,
        negated: bool,
        span: SourceSpan,
    },
    /// `has any @NAME` or `not has any @NAME`.
    SetAny {
        name: CompactString,
        negated: bool,
        span: SourceSpan,
    },
    /// `near WORD >= THRESHOLD` or its `not near` negation, awaiting a
    /// word-vector table.
    Near {
        word: CompactString,
        threshold: SimilarityThreshold,
        negated: bool,
        span: SourceSpan,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiteralComparison {
    Equal,
    NotEqual,
    Contains,
    NotContains,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiteralArgument {
    pub(crate) value: CompactString,
    pub(crate) span: SourceSpan,
}

/// One `vectors:` entry: a word-vector table the catalog's `near` thresholds
/// were chosen against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogVectors {
    /// A display label; the file is identified by its BLAKE3 digest.
    pub resource: CompactString,
    /// The BLAKE3 digest of the table's file, as 64 lowercase hex digits.
    pub blake3: CompactString,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NearQuery {
    pub word: CompactString,
    pub threshold: SimilarityThreshold,
}

impl std::fmt::Display for SimilarityThreshold {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let fraction = format!("{:06}", self.0 % Self::ONE);
        let fraction = fraction.trim_end_matches('0');
        write!(formatter, "{}", self.0 / Self::ONE)?;
        if fraction.is_empty() {
            Ok(())
        } else {
            write!(formatter, ".{fraction}")
        }
    }
}

/// One distinct `near` test of a compiled catalog and the values a
/// word-vector table resolved it to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearTest {
    pub word: CompactString,
    pub threshold: SimilarityThreshold,
    pub values: Arc<[CompactString]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NearResolution {
    /// The catalog was compiled without a word-vector table.
    NoTable,
    /// The table has no vector for the query's word.
    NoVector,
    /// The table could not be read; the message contains the cause.
    Unreadable(Arc<str>),
    Values(Arc<[CompactString]>),
}

/// A minimum cosine similarity in `[0, 1]`, in millionths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimilarityThreshold(u32);

impl SimilarityThreshold {
    const ONE: u32 = 1_000_000;

    /// Parses a decimal with at most six fractional digits; `None` when the
    /// text is not such a decimal or lies outside `[0, 1]`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        if whole.is_empty()
            || fraction.len() > 6
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        let whole = whole.parse::<u32>().ok()?.checked_mul(Self::ONE)?;
        let scale = 10_u32.pow(6 - u32::try_from(fraction.len()).ok()?);
        let fraction = if fraction.is_empty() {
            0
        } else {
            fraction.parse::<u32>().ok()? * scale
        };
        let millionths = whole.checked_add(fraction)?;
        (millionths <= Self::ONE).then_some(Self(millionths))
    }

    /// The threshold in millionths, from 0 to 1,000,000.
    #[must_use]
    pub fn millionths(self) -> u32 {
        self.0
    }
}

/// A token test as parsed, before set and test references resolve.
///
/// Mirrors [`ParsedAttrValue`]'s reason for existing: a reference is scoped to
/// the accumulated catalog, so a test in one document may name a test declared
/// in another and cannot become a literal tree until [`bind`] holds every
/// document.
///
/// `And(vec![])` is the any-token predicate `[]`: distribution of an empty
/// conjunction is one empty branch, which is the zero-attribute predicate the
/// runtime has always compiled to `CompiledPredicate::Empty`.
///
/// [`bind`]: super::bind::bind
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedTest {
    Attr(ParsedAttr),
    Reference {
        argument: Option<LiteralArgument>,
        name: CompactString,
        span: SourceSpan,
    },
    And(Vec<ParsedTest>),
    Or(Vec<ParsedTest>),
    Not(Box<ParsedTest>),
}

/// A `test NAME := <test>.` declaration.
///
/// A value, like [`ParsedSet`] and unlike a definition: it carries no
/// metadata, emits nothing, and is absent from `patterns()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedTestDecl {
    pub(crate) parameter: Option<CompactString>,
    pub(crate) name: CompactString,
    pub(crate) body: ParsedTest,
    pub(crate) span: SourceSpan,
}

/// A `set NAME := {…}.` declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedSet {
    pub(crate) name: CompactString,
    /// The members in NFC, as every attribute except `surface` compares them.
    pub(crate) members: Vec<CompactString>,
    /// The members as written, as `surface` compares them.
    pub(crate) exact_members: Vec<CompactString>,
    /// One `NormalizedLiteral` warning for each member that is not NFC,
    /// reported unless every reference compares the set with `surface`.
    pub(crate) normalized_literals: Vec<Diagnostic>,
    pub(crate) span: SourceSpan,
}

/// A `group NAME := key <op> value(s).` declaration.
///
/// Derives `%NAME` membership from a metadata predicate instead of a
/// per-definition `groups:` list. Like [`ParsedSet`] it is a value, not a
/// definition — it carries no metadata, emits nothing, and is absent from
/// `patterns()` — but unlike a set it lives in the `%` namespace, which is its
/// own: a group named like a fragment is legal, because nothing `@` resolves
/// can ever be a `%name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedGroupDecl {
    pub(crate) name: CompactString,
    /// The metadata key the predicate reads.
    pub(crate) key: CompactString,
    pub(crate) operator: GroupOperator,
    /// The predicate's value operands: one for a scalar operator, one or more
    /// for a set operator. These are always quoted `metadata_string`s because
    /// the predicate reads metadata.
    pub(crate) values: Vec<String>,
    pub(crate) span: SourceSpan,
}

/// The four forms a group predicate takes, mirroring the attribute modes a
/// researcher already writes inside `[…]`: `=`/`!=` take one literal, `in`/
/// `not in` take a braced set.
///
/// All four are existential and two-valued over presence: a definition lacking
/// the key, or carrying a non-string value, satisfies **no** form — including
/// the negated ones. That is the same presence rule `resolve … partition:`
/// applies to its classes, not the `[…]` complement rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GroupOperator {
    Equals,
    NotEquals,
    In,
    NotIn,
}

/// One metadata value and the span of the key that carried it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MetadataEntry {
    pub(crate) value: Value,
    pub(crate) span: SourceSpan,
    /// The entry reached the definition from `defaults` or a bundle.
    pub(crate) inherited: bool,
}

/// Open, JSON-compatible researcher metadata attached to one definition.
pub(crate) type Metadata = Arc<HashMap<CompactString, MetadataEntry>>;

/// Deterministic identity for a source buffer during one compiler operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct SourceId(u32);

impl SourceId {
    pub(crate) const fn new(value: u32) -> Self {
        Self(value)
    }

    /// The raw index, read only by tests asserting source attribution.
    #[cfg(test)]
    pub(crate) const fn value(self) -> u32 {
        self.0
    }
}

/// A checked byte range within one source buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct SourceSpan {
    source: SourceId,
    start: u32,
    end: u32,
}

impl SourceSpan {
    pub(crate) fn new(source: SourceId, byte_range: Range<usize>) -> Result<Self, SourceSpanError> {
        if byte_range.start > byte_range.end {
            return Err(SourceSpanError::ReversedRange);
        }

        Ok(Self {
            source,
            start: u32::try_from(byte_range.start).map_err(|_| SourceSpanError::OffsetOverflow)?,
            end: u32::try_from(byte_range.end).map_err(|_| SourceSpanError::OffsetOverflow)?,
        })
    }

    pub(crate) const fn source(&self) -> SourceId {
        self.source
    }

    pub(crate) fn byte_range(&self) -> Range<u32> {
        self.start..self.end
    }

    pub(crate) const fn start(self) -> u32 {
        self.start
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceSpanError {
    ReversedRange,
    OffsetOverflow,
    InvalidRegistry,
}

/// Private source names and byte-based line indexes for one compile operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SourceRegistry {
    sources: Vec<ParsedSource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedSource {
    name: Arc<str>,
    byte_len: u32,
    line_starts: Box<[u32]>,
}

impl ParsedSource {
    fn new(name: &str, text: &str) -> Result<Self, SourceSpanError> {
        let byte_len = u32::try_from(text.len()).map_err(|_| SourceSpanError::OffsetOverflow)?;
        let mut line_starts = vec![0];
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                line_starts
                    .push(u32::try_from(index + 1).map_err(|_| SourceSpanError::OffsetOverflow)?);
            }
        }
        Ok(Self {
            name: Arc::from(name),
            byte_len,
            line_starts: line_starts.into_boxed_slice(),
        })
    }
}

impl SourceRegistry {
    pub(crate) fn single(name: &str, text: &str) -> Result<Self, SourceSpanError> {
        let mut registry = Self::default();
        registry.register(name, text)?;
        Ok(registry)
    }

    pub(crate) fn register(&mut self, name: &str, text: &str) -> Result<SourceId, SourceSpanError> {
        self.push(ParsedSource::new(name, text)?)
    }

    pub(crate) fn append_single(&mut self, mut source: Self) -> Result<SourceId, SourceSpanError> {
        if source.sources.len() != 1 {
            return Err(SourceSpanError::InvalidRegistry);
        }
        self.push(source.sources.remove(0))
    }

    pub(crate) fn source_label(&self, source: SourceId) -> Arc<str> {
        Arc::clone(&self.source(source).name)
    }

    pub(crate) fn line_column(&self, span: SourceSpan) -> (usize, usize) {
        let source = self.source(span.source);
        assert!(
            span.end <= source.byte_len,
            "source spans must stay within their registered source"
        );
        let line_index = source
            .line_starts
            .partition_point(|line_start| *line_start <= span.start)
            .saturating_sub(1);
        let line_start = source.line_starts[line_index];
        (
            line_index + 1,
            usize::try_from(span.start - line_start).expect("u32 byte columns fit usize") + 1,
        )
    }

    /// Where `span` lies in its registered source.
    pub(crate) fn location(&self, span: SourceSpan) -> DiagnosticLocation {
        let (line, column) = self.line_column(span);
        let range = span.byte_range();
        DiagnosticLocation::with_source_label(
            self.source_label(span.source),
            usize::try_from(range.start).expect("source offsets originated as usize")
                ..usize::try_from(range.end).expect("source offsets originated as usize"),
            line,
            column,
        )
    }

    /// A diagnostic of `severity` at `span`.
    pub(crate) fn diagnostic(
        &self,
        span: SourceSpan,
        code: DiagnosticCode,
        message: impl Into<String>,
        severity: DiagnosticSeverity,
    ) -> Diagnostic {
        Diagnostic::new(code, severity, self.location(span), message)
    }

    pub(crate) fn next_id(&self) -> SourceId {
        SourceId::new(u32::try_from(self.sources.len()).unwrap_or(u32::MAX))
    }

    fn push(&mut self, source: ParsedSource) -> Result<SourceId, SourceSpanError> {
        u32::try_from(self.sources.len()).map_err(|_| SourceSpanError::OffsetOverflow)?;
        let source_id = self.next_id();
        self.sources.push(source);
        Ok(source_id)
    }

    fn source(&self, source: SourceId) -> &ParsedSource {
        self.sources
            .get(source.index())
            .expect("source IDs must refer to a registered compile source")
    }
}

impl SourceId {
    fn index(self) -> usize {
        usize::try_from(self.0).expect("u32 source IDs must fit usize")
    }
}

/// Typed lingrep patterns document meaning before document-wide reference binding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParsedProgram {
    pub(crate) has_literal_bindings: bool,
    pub(crate) definitions: Vec<ParsedDefinition>,
    pub(crate) sources: SourceRegistry,
    /// The document's `policy` block, if it declared one.
    ///
    /// Authored, not bound: binding assigns a [`DefId`] over the catalog's
    /// complete definition list, and evidence synthesis has not appended to
    /// that list yet when a document is lowered.
    ///
    /// [`DefId`]: crate::fsm::policy_program::DefId
    pub(crate) policy: Option<crate::fsm::policy_program::Program>,
    /// Structured analyzer declarations, retained as catalog-wide alternatives.
    pub(crate) analyzers: Vec<ParsedAnalyzerConstraint>,
    /// The `vectors:` entries, as catalog-wide alternatives.
    pub(crate) vectors: Vec<CatalogVectors>,
    /// Every distinct `near` test in the document, in first-appearance order.
    pub(crate) near: IndexMap<NearQuery, NearResolution>,
    /// The fields of the document's `labels:` entry; they apply to the
    /// literals of the definitions in the same document.
    pub(crate) labels: Vec<ParsedLabelDeclaration>,
    /// The document's `set` declarations, in source order.
    ///
    /// Authored, not resolved: a reference may name a set from another
    /// accumulated document, so the catalog's table is assembled at bind.
    pub(crate) sets: Vec<ParsedSet>,
    /// The document's `test` declarations, in source order.
    ///
    /// Beside `sets` and for the identical reason: a test is a value scoped to
    /// the accumulated catalog, so a `[@X]` in one document may name a test
    /// declared in another.
    pub(crate) tests: Vec<ParsedTestDecl>,
    /// The document's `group` declarations, in source order.
    ///
    /// Beside `sets` and `tests` and for the same scoping reason: membership
    /// is derived over the accumulated catalog's definitions, so a predicate
    /// declared in one document selects patterns from another.
    pub(crate) groups: Vec<ParsedGroupDecl>,
}

impl ParsedProgram {
    /// Whether the program holds a declaration other than a definition.
    pub(crate) fn declares_catalog(&self) -> bool {
        let Self {
            has_literal_bindings: _,
            definitions: _,
            sources: _,
            near: _,
            policy,
            analyzers,
            vectors,
            labels,
            sets,
            tests,
            groups,
        } = self;
        policy.is_some()
            || !analyzers.is_empty()
            || !vectors.is_empty()
            || !labels.is_empty()
            || !sets.is_empty()
            || !tests.is_empty()
            || !groups.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedLabelDeclaration {
    pub(crate) attribute: AttributeKey,
    pub(crate) set: crate::fsm::labels::LabelSet,
    pub(crate) span: SourceSpan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedAnalyzerConstraint {
    pub(crate) family: CompactString,
    pub(crate) resource: Option<CompactString>,
    pub(crate) split: Option<CompactString>,
    pub(crate) segmentation: Box<[CompactString]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParsedInterpretation {
    pub(crate) captures: BTreeMap<CompactString, ParsedRole>,
    pub(crate) classify_by: Option<(CompactString, SourceSpan)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedRole {
    pub(crate) role: CompactString,
    pub(crate) labels: BTreeMap<CompactString, crate::fsm::AnalyticalValue>,
    pub(crate) span: SourceSpan,
}

/// One named lingrep patterns definition and its source-level annotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedDefinition {
    pub(crate) expression_range: Option<Range<u32>>,
    pub(crate) has_value_binding: bool,
    pub(crate) parameter: Option<CompactString>,
    pub(crate) measures: Box<[ParsedMeasure]>,
    pub(crate) interpretation: Option<ParsedInterpretation>,
    pub(crate) name: CompactString,
    pub(crate) body: ParsedDefinitionBody,
    pub(crate) metadata: Metadata,
    pub(crate) key: Option<ParsedKey>,
    pub(crate) skip_test: Option<CompactString>,
    pub(crate) span: SourceSpan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedDefinitionBody {
    Pattern {
        visibility: DefinitionVisibility,
        expr: ParsedExpr,
        relations: Box<[ParsedRelation]>,
        enhanced_relations: Box<[ParsedEnhancedRelation]>,
        node_constraints: Box<[ParsedNodeConstraint]>,
        annotation_constraints: Box<[ParsedAnnotationConstraint]>,
    },
    Lexicon {
        by: Box<[AttributeKey]>,
        members: Box<[CompactString]>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Reducer {
    Count,
    Mean,
    Max,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TreeLayer {
    Word,
    Bunsetsu,
    Span(CompactString),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TreeSeries {
    Length,
    Depth,
    OpenLinks,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MeasureSource<C, T, L> {
    Tree(TreeLayer, TreeSeries),
    Depth(TreeLayer, C),
    Words(T),
    Links {
        head: C,
        labels: RelationLabels<L>,
        test: T,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NamedMeasure<C, T, L> {
    pub(crate) name: CompactString,
    pub(crate) span: SourceSpan,
    pub(crate) reducer: Reducer,
    pub(crate) source: MeasureSource<C, T, L>,
}

impl<C, T, L> MeasureSource<C, T, L> {
    pub(crate) fn test(&self) -> Option<&T> {
        match self {
            Self::Links { test, .. } | Self::Words(test) => Some(test),
            _ => None,
        }
    }
}
pub(crate) type ParsedMeasure = NamedMeasure<CompactString, ParsedTest, ParsedLabelTerm>;
pub(crate) type BoundMeasure = NamedMeasure<CompactString, Box<[TokenPredicate]>, RelationLabel>;
pub(crate) type ExecutionMeasure = NamedMeasure<CaptureId, Box<[TokenPredicate]>, RelationLabel>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RelationLabel {
    Plain(RelationStem),
    Deep(Box<DeepRelationLabel>),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RelationStem {
    Exact(CompactString),
    SubtypeOf(CompactString),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DeepRelationLabel {
    pub(crate) stem: Option<RelationStem>,
    pub(crate) feature: CompactString,
    pub(crate) polarity: RelationPolarity,
}

impl RelationStem {
    pub(crate) fn matches(&self, observed: &str) -> bool {
        match self {
            Self::Exact(label) => observed == label.as_str(),
            Self::SubtypeOf(prefix) => observed
                .strip_prefix(prefix.as_str())
                .and_then(|rest| rest.strip_prefix(':'))
                .is_some_and(|subtype| !subtype.is_empty()),
        }
    }

    pub(crate) fn declaration_value(&self) -> &CompactString {
        match self {
            Self::Exact(label) | Self::SubtypeOf(label) => label,
        }
    }

    fn authored(&self) -> CompactString {
        match self {
            Self::Exact(label) => label.clone(),
            Self::SubtypeOf(prefix) => CompactString::from(format!("{prefix}:*")),
        }
    }

    fn charged_bytes(&self) -> usize {
        self.declaration_value().len()
            + if matches!(self, Self::SubtypeOf(_)) {
                2
            } else {
                0
            }
    }

    fn parse(term: &str) -> Option<Self> {
        use crate::fsm::types::is_relation_feature_name;
        static SUBTYPE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"\A[\p{Ll}\p{Lo}\p{Lm}\p{M}0-9_]+\z")
                .expect("relation subtype regex")
        });
        let (prefix, suffix) = term
            .split_once(':')
            .map_or((term, None), |(base, rest)| (base, Some(rest)));
        if !is_relation_feature_name(prefix) {
            return None;
        }
        match suffix {
            Some("*") => Some(Self::SubtypeOf(prefix.into())),
            Some(rest) if !rest.split(':').all(|part| SUBTYPE.is_match(part)) => None,
            _ => Some(Self::Exact(term.into())),
        }
    }
}

impl RelationLabel {
    pub(crate) fn matches(&self, observed: &str) -> bool {
        match self {
            Self::Plain(stem) => stem.matches(observed),
            Self::Deep(test) => {
                crate::fsm::types::split_deep_relation(observed).is_some_and(|(stem, feature)| {
                    test.stem
                        .as_ref()
                        .is_none_or(|expected| expected.matches(stem))
                        && ((feature == Some(test.feature.as_str()))
                            == (test.polarity == RelationPolarity::Positive))
                })
            }
        }
    }

    pub(crate) fn authored(&self) -> CompactString {
        match self {
            Self::Plain(stem) => stem.authored(),
            Self::Deep(test) => {
                let stem = test
                    .stem
                    .as_ref()
                    .map_or(CompactString::const_new("*"), RelationStem::authored);
                let exclusion = if test.polarity == RelationPolarity::Negative {
                    "!"
                } else {
                    ""
                };
                CompactString::from(format!("{stem}@{exclusion}{}", test.feature))
            }
        }
    }

    pub(crate) fn charged_bytes(&self) -> usize {
        match self {
            Self::Plain(stem) => stem.charged_bytes(),
            Self::Deep(test) => {
                std::mem::size_of_val(test.as_ref())
                    + test.stem.as_ref().map_or(0, RelationStem::charged_bytes)
                    + test.feature.len()
            }
        }
    }

    pub(crate) fn parse_term(term: &str) -> Option<impl Iterator<Item = Self>> {
        let family = term
            .strip_prefix("family(")
            .and_then(|rest| rest.split_once(')'))
            .or_else(|| term.split_once('*'));
        let (first, extra) = if let Some((base, suffix)) = family
            && crate::fsm::types::is_relation_feature_name(base)
            && (suffix.is_empty() || suffix.starts_with('@'))
        {
            (
                Self::parse(&format!("{base}{suffix}"))?,
                Some(Self::parse(&format!("{base}:*{suffix}"))?),
            )
        } else {
            (Self::parse(term)?, None)
        };
        Some(std::iter::once(first).chain(extra))
    }

    pub(crate) fn parse(term: &str) -> Option<Self> {
        let Some((stem, feature)) = term.split_once('@') else {
            return RelationStem::parse(term).map(Self::Plain);
        };
        let (feature, polarity) = match feature.strip_prefix('!') {
            Some(feature) => (feature, RelationPolarity::Negative),
            None => (feature, RelationPolarity::Positive),
        };
        if !crate::fsm::types::is_relation_feature_name(feature) {
            return None;
        }
        let stem = if stem == "*" {
            None
        } else {
            Some(RelationStem::parse(stem)?)
        };
        Some(Self::Deep(Box::new(DeepRelationLabel {
            stem,
            feature: feature.into(),
            polarity,
        })))
    }
}

/// The relation predicate inside one `-[...]->` bracket.
///
/// `Any` means any present `dep.rel`; it is not represented as an empty or
/// synthetic label set, so every compiler phase must handle the distinction
/// explicitly. `Listed` is the existing disjunction of literal and named-set
/// terms before binding, and resolved label matchers afterwards.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RelationLabels<T> {
    Any,
    Listed(Box<[T]>),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RelationExtent<T> {
    Edge,
    Path,
    First(T),
    Last(T),
}

impl<T> RelationExtent<T> {
    pub(crate) fn boundary(&self) -> Option<&T> {
        match self {
            Self::First(labels) | Self::Last(labels) => Some(labels),
            Self::Edge | Self::Path => None,
        }
    }

    pub(crate) fn map_ref<U>(&self, f: impl FnOnce(&T) -> U) -> RelationExtent<U> {
        match self {
            Self::Edge => RelationExtent::Edge,
            Self::Path => RelationExtent::Path,
            Self::First(labels) => RelationExtent::First(f(labels)),
            Self::Last(labels) => RelationExtent::Last(f(labels)),
        }
    }
}

/// One term of an authored `where` bracket, before set references resolve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedLabelTerm {
    Label(RelationLabel),
    /// `@name`, resolved against the accumulated catalog's `set` declarations
    /// at bind, exactly where `[x in @S]` resolves.
    SetReference {
        name: CompactString,
        span: SourceSpan,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RelationPolarity {
    Positive,
    Negative,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DependentRequirement {
    Measure(CompactString),
    Exists,
    Absent,
    Count {
        min: usize,
        max: Option<usize>,
        binding: Option<CompactString>,
    },
}

impl DependentRequirement {
    pub(crate) fn binding(&self) -> Option<&CompactString> {
        match self {
            Self::Measure(name)
            | Self::Count {
                binding: Some(name),
                ..
            } => Some(name),
            _ => None,
        }
    }
}

/// The parsed dependent side of a `where` edge.
///
/// A predicate is retained as its unresolved Boolean test until binding can
/// resolve catalog-scoped `test` and `set` references under the shared
/// expansion budgets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedRelationTarget<T> {
    Captured {
        polarity: RelationPolarity,
        capture: T,
        span: SourceSpan,
    },
    Anonymous {
        polarity: RelationPolarity,
        span: SourceSpan,
    },
    Predicate {
        requirement: DependentRequirement,
        test: ParsedTest,
        span: SourceSpan,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RelationTarget<T> {
    Captured {
        polarity: RelationPolarity,
        capture: T,
        span: SourceSpan,
    },
    Anonymous {
        polarity: RelationPolarity,
        span: SourceSpan,
    },
    Predicate {
        requirement: DependentRequirement,
        predicates: Box<[TokenPredicate]>,
        span: SourceSpan,
    },
}

/// One authored `where` constraint — `$head -[labels]-> $dependent` — before
/// its capture names and set references are resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedRelation {
    pub(crate) head: CompactString,
    pub(crate) head_span: SourceSpan,
    pub(crate) labels: RelationLabels<ParsedLabelTerm>,
    pub(crate) label_span: SourceSpan,
    pub(crate) target: ParsedRelationTarget<CompactString>,
}

/// One `where` constraint with its label set resolved, before its capture
/// names are.
///
/// Set references are gone by this point: `labels` is either `Any` or holds
/// only matchers, which is why a `set` member that is not a well-formed
/// relation label is a bind diagnostic and not a runtime surprise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundRelation {
    pub(crate) head: CompactString,
    pub(crate) head_span: SourceSpan,
    pub(crate) labels: RelationLabels<RelationLabel>,
    pub(crate) label_span: SourceSpan,
    pub(crate) target: RelationTarget<CompactString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedEnhancedEndpoint {
    Reference {
        name: CompactString,
        span: SourceSpan,
    },
    Binding {
        name: CompactString,
        test: ParsedTest,
        span: SourceSpan,
    },
    BasicHead {
        dependent: CompactString,
        span: SourceSpan,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NodeConstraint<T> {
    pub(crate) operands: Box<[T]>,
    pub(crate) comparison: NodeComparison,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NodeComparison {
    SourceOrder,
    NextWord,
    Attributes {
        keys: [AttributeKey; 2],
        equal: bool,
    },
}

/// The dependency graph a graph relation reads: basic `dep.head` and
/// `dep.rel`, or `dep.enhanced`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DependencyLayer {
    Basic,
    Enhanced,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PathOp<L, P> {
    Step {
        labels: L,
        inverse: bool,
        next: usize,
    },
    Test {
        predicates: P,
        next: usize,
    },
    Split(usize, usize),
    Accept,
}

pub(crate) type ParsedPathOp = PathOp<(RelationLabels<ParsedLabelTerm>, SourceSpan), ParsedTest>;
pub(crate) type BoundPath = Arc<[PathOp<RelationLabels<RelationLabel>, Box<[TokenPredicate]>>]>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedEnhancedRelation {
    pub(crate) regular: Option<Box<[ParsedPathOp]>>,
    pub(crate) extent: RelationExtent<(RelationLabels<ParsedLabelTerm>, SourceSpan)>,
    pub(crate) layer: DependencyLayer,
    pub(crate) polarity: RelationPolarity,
    pub(crate) head: ParsedEnhancedEndpoint,
    pub(crate) labels: RelationLabels<ParsedLabelTerm>,
    pub(crate) label_span: SourceSpan,
    pub(crate) edge: Option<(CompactString, SourceSpan)>,
    pub(crate) dependent: ParsedEnhancedEndpoint,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum BoundEnhancedEndpoint {
    Reference {
        name: CompactString,
        span: SourceSpan,
    },
    Binding {
        name: CompactString,
        predicates: Box<[TokenPredicate]>,
        span: SourceSpan,
    },
    BasicHead {
        dependent: CompactString,
        span: SourceSpan,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundEnhancedRelation {
    pub(crate) regular: Option<BoundPath>,
    pub(crate) extent: RelationExtent<RelationLabels<RelationLabel>>,
    pub(crate) layer: DependencyLayer,
    pub(crate) polarity: RelationPolarity,
    pub(crate) head: BoundEnhancedEndpoint,
    pub(crate) labels: RelationLabels<RelationLabel>,
    pub(crate) label_span: SourceSpan,
    pub(crate) edge: Option<(CompactString, SourceSpan)>,
    pub(crate) dependent: BoundEnhancedEndpoint,
}

impl ParsedDefinition {
    pub(crate) fn visibility(&self) -> Option<DefinitionVisibility> {
        match &self.body {
            ParsedDefinitionBody::Pattern { visibility, .. } => Some(*visibility),
            ParsedDefinitionBody::Lexicon { .. } => None,
        }
    }

    pub(crate) fn expr(&self) -> Option<&ParsedExpr> {
        match &self.body {
            ParsedDefinitionBody::Pattern { expr, .. } => Some(expr),
            ParsedDefinitionBody::Lexicon { .. } => None,
        }
    }

    pub(crate) fn is_emitting(&self) -> bool {
        !matches!(self.visibility(), Some(DefinitionVisibility::Fragment))
    }

    pub(crate) fn is_ordinary_pattern(&self) -> bool {
        matches!(self.visibility(), Some(DefinitionVisibility::Pattern))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedKey {
    /// The attribute's span for each projection, in the same order; `None` for `term`.
    pub(crate) attribute_spans: Vec<Option<SourceSpan>>,
    pub(crate) projections: Vec<KeyProjection>,
    pub(crate) source_span: SourceSpan,
    pub(crate) inherited: bool,
}

/// A `skip: @T` entry: the test whose tokens a pattern steps over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedSkip {
    pub(crate) test: CompactString,
    pub(crate) test_span: SourceSpan,
    pub(crate) key_span: SourceSpan,
    pub(crate) inherited: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DefinitionVisibility {
    Pattern,
    Fragment,
}

impl DefinitionVisibility {
    /// The keyword a catalog writes for this visibility.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Pattern => "pattern",
            Self::Fragment => "fragment",
        }
    }
}

/// The token attribute a `same_as` span comparison projects through.
///
/// A thin wrapper over [`AttributeKey`] rather than a closed enum: the
/// identifier after `by=` resolves through the same name lookup a token
/// predicate's attribute does, so `[x=…]` and `by=x` can never diverge. The
/// projection changes only which attribute is compared — never the width or
/// slot mechanics the polynomial bound rests on.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct CaptureProjection(pub(crate) AttributeKey);

impl CaptureProjection {
    pub(crate) const fn attribute(&self) -> &AttributeKey {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum LookDirection {
    PrecededBy,
    FollowedBy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum LookPolarity {
    Positive,
    Negative,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LookaroundExpr<E> {
    pub(crate) direction: LookDirection,
    pub(crate) polarity: LookPolarity,
    pub(crate) scope: Option<crate::fsm::LookaroundScope>,
    pub(crate) skip_reach: Option<usize>,
    pub(crate) body: Box<E>,
    pub(crate) span: SourceSpan,
}

/// Closed source-level lingrep patterns expression meaning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedExpr {
    Token(ParsedTest, SourceSpan),
    Assertion(PositionAssertion),
    Lookaround(LookaroundExpr<ParsedExpr>),
    Sequence(Vec<ParsedExpr>),
    Alternation(Vec<ParsedExpr>),
    Intersection {
        operands: Vec<ParsedExpr>,
        span: SourceSpan,
    },
    /// Named one-token nodes whose sentence order is unconstrained.
    AnyOrder {
        operands: Vec<ParsedExpr>,
        span: SourceSpan,
    },
    Repeat {
        expr: Box<ParsedExpr>,
        min: usize,
        max: Option<usize>,
    },
    Group(Box<ParsedExpr>),
    NamedGroup {
        name: CompactString,
        expr: Box<ParsedExpr>,
        span: SourceSpan,
    },
    SameAs {
        name: CompactString,
        projection: CaptureProjection,
        span: SourceSpan,
    },
    Reference {
        argument: Option<LiteralArgument>,
        name: CompactString,
        instance: Option<CompactString>,
        span: SourceSpan,
    },
}

/// An expression whose operands are expressions of the same kind.
pub(crate) trait ExprTree: Sized {
    /// The expressions nested directly inside this one, in source order.
    fn children(&self) -> &[Self];

    /// This expression and every expression nested in it, in preorder.
    fn descendants(&self) -> Descendants<'_, Self> {
        Descendants { stack: vec![self] }
    }

    /// [`Self::descendants`], each paired with a context inherited along its
    /// path: this expression carries `root`, and each child of `parent`
    /// carries `step(parent, context of parent)`.
    fn descendants_with<C: Clone, F: Fn(&Self, &C) -> C>(
        &self,
        root: C,
        step: F,
    ) -> DescendantsWith<'_, Self, C, F> {
        DescendantsWith {
            stack: vec![(self, root)],
            step,
        }
    }
}

/// The preorder walk of [`ExprTree::descendants_with`].
pub(crate) struct DescendantsWith<'e, E, C, F> {
    stack: Vec<(&'e E, C)>,
    step: F,
}

impl<'e, E: ExprTree, C: Clone, F: Fn(&E, &C) -> C> Iterator for DescendantsWith<'e, E, C, F> {
    type Item = (&'e E, C);

    fn next(&mut self) -> Option<(&'e E, C)> {
        let (next, context) = self.stack.pop()?;
        let inherited = (self.step)(next, &context);
        self.stack.extend(
            next.children()
                .iter()
                .rev()
                .map(|child| (child, inherited.clone())),
        );
        Some((next, context))
    }
}

/// The preorder walk of [`ExprTree::descendants`].
pub(crate) struct Descendants<'e, E> {
    stack: Vec<&'e E>,
}

impl<'e, E: ExprTree> Iterator for Descendants<'e, E> {
    type Item = &'e E;

    fn next(&mut self) -> Option<&'e E> {
        let next = self.stack.pop()?;
        self.stack.extend(next.children().iter().rev());
        Some(next)
    }
}

impl ExprTree for ParsedExpr {
    fn children(&self) -> &[Self] {
        match self {
            Self::Sequence(parts)
            | Self::Alternation(parts)
            | Self::Intersection {
                operands: parts, ..
            }
            | Self::AnyOrder {
                operands: parts, ..
            } => parts,
            Self::Repeat { expr, .. } | Self::Group(expr) | Self::NamedGroup { expr, .. } => {
                std::slice::from_ref(expr)
            }
            Self::Lookaround(lookaround) => std::slice::from_ref(&lookaround.body),
            Self::Token(..) | Self::Assertion(_) | Self::SameAs { .. } | Self::Reference { .. } => {
                &[]
            }
        }
    }
}

impl ExprTree for BoundExpr {
    fn children(&self) -> &[Self] {
        match self {
            Self::Sequence(parts)
            | Self::Alternation(parts)
            | Self::Intersection {
                operands: parts, ..
            }
            | Self::AnyOrder {
                operands: parts, ..
            } => parts,
            Self::Repeat { expr, .. } | Self::Capture { expr, .. } => std::slice::from_ref(expr),
            Self::Lookaround(lookaround) => std::slice::from_ref(&lookaround.body),
            Self::Token(_)
            | Self::ValueTest { .. }
            | Self::Assertion(_)
            | Self::SameAs { .. }
            | Self::Definition { .. } => &[],
        }
    }
}

impl ExprTree for ExecutionExpr {
    fn children(&self) -> &[Self] {
        match self {
            Self::Sequence(parts)
            | Self::Alternation(parts)
            | Self::Intersection {
                operands: parts, ..
            }
            | Self::AnyOrder {
                operands: parts, ..
            } => parts,
            Self::Repeat { expr, .. } | Self::Capture { expr, .. } => std::slice::from_ref(expr),
            Self::Token(_) | Self::ValueTest { .. } | Self::Assertion(_) | Self::SameAs { .. } => {
                &[]
            }
        }
    }
}

/// Stable source-order identity for a validated definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DefinitionId(u32);

impl DefinitionId {
    pub(crate) const fn new(value: u32) -> Self {
        Self(value)
    }

    pub(crate) fn index(self) -> usize {
        usize::try_from(self.0).expect("u32 definition IDs must fit usize")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct CaptureDeclId(u32);

impl CaptureDeclId {
    pub(crate) const fn new(value: u32) -> Self {
        Self(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaptureExport {
    pub(crate) source: CaptureDeclId,
    pub(crate) destination: CaptureDeclId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct CaptureId(u32);

impl CaptureId {
    pub(crate) const fn new(value: u32) -> Self {
        Self(value)
    }

    pub(crate) fn index(self) -> usize {
        usize::try_from(self.0).expect("u32 capture IDs must fit usize")
    }
}

/// Typed lingrep patterns document meaning after reference resolution and validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundProgram {
    pub(crate) definitions: Vec<BoundDefinition>,
    pub(crate) sources: SourceRegistry,
    /// The catalog's `set` declarations, carried past resolution so an unused
    /// one can be named and pointed at.
    pub(crate) sets: Vec<ParsedSet>,
    /// Which sets each definition referenced, recorded while binding resolved
    /// them.
    ///
    /// Resolution is lossy by design — a bound token holds `AttrValue` and no
    /// name — and reachability runs after it. Recovering this from predicate
    /// values afterwards is not possible, so it is carried rather than
    /// rediscovered.
    pub(crate) set_uses: BTreeMap<DefinitionId, BTreeSet<CompactString>>,
    /// The catalog's `test` declarations, carried past resolution for the
    /// reason `sets` is: an unused one has to be named and pointed at.
    pub(crate) tests: Vec<ParsedTestDecl>,
    /// Which tests each definition referenced, transitively through the test
    /// table, recorded while binding resolved them.
    ///
    /// Lossy for the same reason `set_uses` is: a bound token holds
    /// `AttrValue` and no name, so this cannot be recovered afterwards.
    pub(crate) test_uses: BTreeMap<DefinitionId, BTreeSet<CompactString>>,
    /// Per definition, the authored span of each `BoundExpr::Token` of its
    /// body in pre-order. A token test with several disjunctive branches
    /// repeats its span once per branch.
    pub(crate) token_spans: BTreeMap<DefinitionId, Box<[SourceSpan]>>,
}

/// A validated definition with stable identity and no source-buffer borrow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundDefinition {
    pub(crate) expression_range: Option<Range<u32>>,
    pub(crate) measures: Box<[BoundMeasure]>,
    pub(crate) interpretation: Option<ParsedInterpretation>,
    pub(crate) id: DefinitionId,
    pub(crate) source: SourceId,
    pub(crate) name: CompactString,
    pub(crate) body: BoundDefinitionBody,
    pub(crate) metadata: Metadata,
    pub(crate) key: Option<ParsedKey>,
    /// The declaration's own span, kept so a diagnostic about the definition
    /// itself — rather than about something inside its body — has somewhere to
    /// point.
    pub(crate) span: SourceSpan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BoundDefinitionBody {
    Pattern {
        visibility: DefinitionVisibility,
        expr: BoundExpr,
        relations: Box<[BoundRelation]>,
        enhanced_relations: Box<[BoundEnhancedRelation]>,
        node_constraints: Box<[ParsedNodeConstraint]>,
        annotation_constraints: Box<[ParsedAnnotationConstraint]>,
    },
    Lexicon {
        by: Box<[AttributeKey]>,
        members: Box<[CompactString]>,
    },
}

impl BoundDefinition {
    pub(crate) fn visibility(&self) -> Option<DefinitionVisibility> {
        match &self.body {
            BoundDefinitionBody::Pattern { visibility, .. } => Some(*visibility),
            BoundDefinitionBody::Lexicon { .. } => None,
        }
    }

    pub(crate) fn expr(&self) -> Option<&BoundExpr> {
        match &self.body {
            BoundDefinitionBody::Pattern { expr, .. } => Some(expr),
            BoundDefinitionBody::Lexicon { .. } => None,
        }
    }

    pub(crate) fn relations(&self) -> &[BoundRelation] {
        match &self.body {
            BoundDefinitionBody::Pattern { relations, .. } => relations,
            BoundDefinitionBody::Lexicon { .. } => &[],
        }
    }

    pub(crate) fn enhanced_relations(&self) -> &[BoundEnhancedRelation] {
        match &self.body {
            BoundDefinitionBody::Pattern {
                enhanced_relations, ..
            } => enhanced_relations,
            BoundDefinitionBody::Lexicon { .. } => &[],
        }
    }

    pub(crate) fn annotation_constraints(&self) -> &[ParsedAnnotationConstraint] {
        match &self.body {
            BoundDefinitionBody::Pattern {
                annotation_constraints,
                ..
            } => annotation_constraints,
            BoundDefinitionBody::Lexicon { .. } => &[],
        }
    }

    pub(crate) fn node_constraints(&self) -> &[ParsedNodeConstraint] {
        match &self.body {
            BoundDefinitionBody::Pattern {
                node_constraints, ..
            } => node_constraints,
            BoundDefinitionBody::Lexicon { .. } => &[],
        }
    }

    pub(crate) fn is_emitting(&self) -> bool {
        !matches!(self.visibility(), Some(DefinitionVisibility::Fragment))
    }

    pub(crate) fn is_ordinary_pattern(&self) -> bool {
        matches!(self.visibility(), Some(DefinitionVisibility::Pattern))
    }
}

/// Closed validated lingrep patterns expression meaning with ID-based references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BoundExpr {
    Token(TokenPredicate),
    ValueTest {
        name: CompactString,
        slot: usize,
        predicate: TokenPredicate,
        attribute: AttributeKey,
        span: SourceSpan,
    },
    Assertion(PositionAssertion),
    Lookaround(LookaroundExpr<BoundExpr>),
    Sequence(Box<[BoundExpr]>),
    Alternation(Box<[BoundExpr]>),
    /// `E1 & E2`: every operand must match the same span.
    Intersection {
        operands: Box<[BoundExpr]>,
        span: SourceSpan,
    },
    AnyOrder {
        operands: Box<[BoundExpr]>,
        span: SourceSpan,
    },
    Repeat {
        expr: Box<BoundExpr>,
        min: usize,
        max: Option<usize>,
    },
    Capture {
        declaration: CaptureDeclId,
        name: CompactString,
        expr: Box<BoundExpr>,
        span: SourceSpan,
    },
    SameAs {
        declaration: CaptureDeclId,
        projection: CaptureProjection,
        span: SourceSpan,
    },
    Definition {
        id: DefinitionId,
        instance: Option<CompactString>,
        exports: Box<[CaptureExport]>,
        span: SourceSpan,
    },
}

impl LookaroundExpr<BoundExpr> {
    pub(crate) fn specialized_previous_token(&self) -> Option<&TokenPredicate> {
        if self.direction == LookDirection::PrecededBy
            && self.polarity == LookPolarity::Positive
            && self.scope.is_none()
            && let BoundExpr::Token(predicate) = self.body.as_ref()
        {
            return Some(predicate);
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionExpr {
    Token(TokenPredicate),
    ValueTest {
        slot: usize,
        predicate: TokenPredicate,
        attribute: AttributeKey,
        span: SourceSpan,
    },
    Assertion(PositionAssertion),
    Sequence(Box<[ExecutionExpr]>),
    Alternation(Box<[ExecutionExpr]>),
    /// `E1 & E2`: every operand must match the same span.
    Intersection {
        operands: Box<[ExecutionExpr]>,
        span: SourceSpan,
    },
    AnyOrder {
        operands: Box<[ExecutionExpr]>,
        span: SourceSpan,
    },
    Repeat {
        expr: Box<ExecutionExpr>,
        min: usize,
        max: Option<usize>,
    },
    Capture {
        id: CaptureId,
        name: CompactString,
        witness: Option<Box<WitnessSite>>,
        lookup: Option<CompactString>,
        path: CompactString,
        span: SourceSpan,
        expr: Box<ExecutionExpr>,
    },
    SameAs {
        capture: CaptureId,
        projection: CaptureProjection,
        span: SourceSpan,
    },
}

impl ExecutionExpr {
    /// Whether running this body ever consults a general lookaround.
    ///
    /// Asked of **every** materialized execution definition, including the
    /// `ExecutionRoute::Dense` ones that build no plan at all. Restricting
    /// it to the capture and span-equality definitions would be correct only
    /// because `DenseMachine::queries_lookaround` covers `Plain` — and that
    /// cross-half reasoning is what asking each executor about its own input
    /// exists to remove.
    ///
    /// A lookaround that lowered to `PositionAssertion::PreviousToken` is
    /// not counted: the specialization answers it from the token slice with
    /// no session at all. Nor is one reachable only from a fragment — an
    /// anchor's `exclude`, say — since materialization never expands it.
    ///
    /// Under-reporting is not a slow path: a plan built as assertion-free
    /// reaches `NoAssertions::holds`, which is `unreachable!`.
    pub(crate) fn queries_lookaround(&self) -> bool {
        self.descendants().any(|expr| {
            matches!(
                expr,
                Self::Assertion(crate::fsm::PositionAssertion::Lookaround(_))
            )
        })
    }
}

impl ExecutionExpr {
    /// Whether the consumed body contains an `any_order` group. A lookaround
    /// body consumes nothing and is not searched.
    pub(crate) fn contains_any_order(&self) -> bool {
        self.descendants()
            .any(|expr| matches!(expr, Self::AnyOrder { .. }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionRoute {
    Dense,
    /// The dense NFA recognizes the span. A program replays it to recover bindings.
    CaptureReplay,
    /// The program enumerates candidates and applies their constraints before
    /// the longest-span policy can discard shorter candidates.
    WholeDefinition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RelationAnchor {
    Source,
    Target,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DocumentRelationFilter {
    pub(crate) layer: RelationLayer,
    pub(crate) label: Option<String>,
    pub(crate) anchor_end: RelationAnchor,
    pub(crate) endpoint_name: Option<CompactString>,
    pub(crate) edge_name: Option<CompactString>,
    pub(crate) properties: Vec<RelationPropertyTest>,
}

pub(crate) const ENTITY_MENTION_SPAN_KIND: &str = "knp.base_phrase";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AnnotationConstraint<Operand, Capture> {
    SpanPath {
        kind: String,
        /// Governor first when parsed, dependent first when bound.
        nodes: Box<[Operand]>,
    },
    Alternate {
        capture: Capture,
        properties: Vec<ReadingPropertyTest>,
    },
    Relation {
        anchor: Operand,
        filter: DocumentRelationFilter,
    },
    SharedEntity {
        anchor: Operand,
        membership: MembershipKind,
        endpoint_name: Option<CompactString>,
    },
}

impl<Operand, Capture> AnnotationConstraint<Operand, Capture> {
    pub(crate) fn span_kind(&self) -> Option<&str> {
        match self {
            Self::SpanPath { kind, .. } => Some(kind),
            Self::Relation { filter, .. } => Some(filter.layer.span_kind()),
            Self::SharedEntity { .. } => Some(ENTITY_MENTION_SPAN_KIND),
            Self::Alternate { .. } => None,
        }
    }

    pub(crate) fn uses_document_links(&self) -> bool {
        matches!(self, Self::Relation { .. } | Self::SharedEntity { .. })
    }

    pub(crate) fn is_alternate(&self) -> bool {
        matches!(self, Self::Alternate { .. })
    }

    pub(crate) fn span_operands(&self) -> &[Operand] {
        match self {
            Self::SpanPath { nodes, .. } => nodes,
            Self::Relation { anchor, .. } | Self::SharedEntity { anchor, .. } => {
                std::slice::from_ref(anchor)
            }
            Self::Alternate { .. } => &[],
        }
    }

    pub(crate) fn document_bindings(&self) -> impl Iterator<Item = &CompactString> {
        let names = match self {
            Self::Relation { filter, .. } => {
                [filter.endpoint_name.as_ref(), filter.edge_name.as_ref()]
            }
            Self::SharedEntity { endpoint_name, .. } => [endpoint_name.as_ref(), None],
            _ => [None, None],
        };
        names.into_iter().flatten()
    }
}

pub(crate) type ParsedAnnotationConstraint =
    AnnotationConstraint<ParsedSpanOperand, (CompactString, SourceSpan)>;
pub(crate) type BoundAnnotationConstraint =
    AnnotationConstraint<SpanOperand, (CaptureId, SourceSpan)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedSpanOperand {
    pub(crate) capture: CompactString,
    pub(crate) source: SourceSpan,
    pub(crate) position: SpanPosition,
    pub(crate) label: Option<String>,
    pub(crate) incoming_label: Option<String>,
    pub(crate) properties: Vec<SpanPropertyTest>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SpanPosition {
    #[default]
    Inside,
    Whole,
    Head,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SpanOperand {
    pub(crate) source: Option<SourceSpan>,
    pub(crate) capture: Option<CaptureId>,
    pub(crate) position: SpanPosition,
    pub(crate) label: Option<String>,
    pub(crate) incoming_label: Option<String>,
    pub(crate) properties: Vec<SpanPropertyTest>,
}

impl SpanOperand {
    pub(crate) fn metadata_matches(&self, span: &crate::token_match::SentenceSpan) -> bool {
        self.label
            .as_ref()
            .is_none_or(|label| span.label.as_ref() == Some(label))
            && self.incoming_label.as_ref().is_none_or(|label| {
                span.annotations
                    .as_ref()
                    .and_then(|a| a.dependency_type.as_ref())
                    == Some(label)
            })
            && (self.properties.is_empty()
                || span.annotations.as_ref().is_some_and(|annotations| {
                    self.properties.iter().all(|test| test.matches(annotations))
                }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SpanPropertyTest {
    Feature(String),
    Memo(String),
    HeadSource(String),
    CaseFrame(String),
    UnfilledCase(String),
    DependencyType(String),
}

impl SpanPropertyTest {
    fn matches(&self, annotations: &crate::token_match::SpanAnnotations) -> bool {
        match self {
            Self::Feature(value) => annotations.features.contains(value),
            Self::Memo(value) => annotations.memo.as_ref() == Some(value),
            Self::HeadSource(value) => annotations.head_source.as_ref() == Some(value),
            Self::CaseFrame(value) => annotations.case_frame.as_ref() == Some(value),
            Self::UnfilledCase(value) => annotations.unfilled_cases.contains(value),
            Self::DependencyType(value) => annotations.dependency_type.as_ref() == Some(value),
        }
    }

    pub(crate) fn string_bytes(&self) -> usize {
        match self {
            Self::Feature(value)
            | Self::Memo(value)
            | Self::HeadSource(value)
            | Self::CaseFrame(value)
            | Self::UnfilledCase(value)
            | Self::DependencyType(value) => value.len(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RelationPropertyTest {
    ArgumentType(String),
    Mode(String),
    Tag(String),
    Optional(bool),
    Explicit(bool),
}

impl RelationPropertyTest {
    pub(crate) fn matches(&self, annotation: &DocumentRelation) -> bool {
        match self {
            Self::ArgumentType(value) => annotation.argument_type.as_ref() == Some(value),
            Self::Mode(value) => annotation.mode.as_ref() == Some(value),
            Self::Tag(value) => annotation.tag.as_ref() == Some(value),
            Self::Optional(value) => annotation.optional == Some(*value),
            Self::Explicit(value) => annotation.explicit == Some(*value),
        }
    }

    pub(crate) fn string_bytes(&self) -> usize {
        match self {
            Self::ArgumentType(value) | Self::Mode(value) | Self::Tag(value) => value.len(),
            Self::Optional(_) | Self::Explicit(_) => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ReadingField {
    Lemma,
    Reading,
    PosId,
    SubposId,
    ConjugationTypeId,
    ConjugationFormId,
    Semantics,
}

impl ReadingField {
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        [
            Self::Lemma,
            Self::Reading,
            Self::PosId,
            Self::SubposId,
            Self::ConjugationTypeId,
            Self::ConjugationFormId,
            Self::Semantics,
        ]
        .into_iter()
        .find(|field| field.key() == key)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Lemma => "lemma",
            Self::Reading => "juman.reading",
            Self::PosId => "juman.posid",
            Self::SubposId => "juman.subposid",
            Self::ConjugationTypeId => "juman.ctypeid",
            Self::ConjugationFormId => "juman.cformid",
            Self::Semantics => "juman.semantics",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ReadingPropertyTest {
    pub(crate) field: ReadingField,
    pub(crate) value: String,
}

pub(crate) fn alternate_reading_matches(entry: &str, properties: &[ReadingPropertyTest]) -> bool {
    let Some(payload) = entry.strip_prefix("knp.alternate=") else {
        return false;
    };
    let decoded = crate::corpus::conllu::decode_knp_misc(payload);
    let Ok(reading) = serde_json::from_str::<BTreeMap<String, String>>(&decoded) else {
        return false;
    };
    properties
        .iter()
        .all(|test| reading.get(test.field.key()) == Some(&test.value))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InterpretationRecipe {
    pub(crate) captures: BTreeMap<CaptureId, usize>,
    pub(crate) roles: Vec<(
        CompactString,
        BTreeMap<CompactString, crate::fsm::AnalyticalValue>,
    )>,
    pub(crate) classify_by: Option<CompactString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionDefinition {
    pub(crate) inspection: super::InspectionPlan,
    pub(crate) measures: Box<[ExecutionMeasure]>,
    pub(crate) interpretation: Option<Box<InterpretationRecipe>>,
    pub(crate) annotation_constraints: Box<[BoundAnnotationConstraint]>,
    pub(crate) name: CompactString,
    pub(crate) expr: ExecutionExpr,
    pub(crate) route: ExecutionRoute,
    /// Basic edge constraints resolved against captures and graph declarations.
    pub(crate) relations: Box<[ExecutionRelation]>,
    pub(crate) enhanced_relations: Box<[ExecutionEnhancedRelation]>,
    pub(crate) node_constraints: Box<[ExecutionNodeConstraint]>,
    /// Observable graph variables in canonical binding-kind/name order.
    pub(crate) graph_bindings: Box<[ExecutionGraphBindingDecl]>,
    pub(crate) metadata: Metadata,
    pub(crate) key: Option<ParsedKey>,
    pub(crate) source: SourceId,
    pub(crate) span: SourceSpan,
}

impl ExecutionDefinition {
    /// Whether to keep a selected span when another span from the same
    /// definition starts strictly earlier and ends strictly later.
    ///
    /// References expand the token expression, so an `any_order` group in a
    /// reference counts toward this rule and the target's constraints do not.
    pub(crate) fn publishes_nested_matches(&self) -> bool {
        !self.relations.is_empty()
            || !self.enhanced_relations.is_empty()
            || !self.node_constraints.is_empty()
            || !self.annotation_constraints.is_empty()
            || self.expr.contains_any_order()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RelationHead {
    Surface(CaptureId),
    /// Index into the definition's canonical graph declarations.
    Node(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionRelation {
    pub(crate) head: RelationHead,
    pub(crate) head_span: SourceSpan,
    pub(crate) labels: RelationLabels<RelationLabel>,
    pub(crate) label_span: SourceSpan,
    pub(crate) target: RelationTarget<CaptureId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionEnhancedEndpoint {
    Surface(CaptureId),
    BasicHead(CaptureId),
    Graph {
        name: CompactString,
        predicates: Box<[TokenPredicate]>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExecutionEnhancedRelation {
    pub(crate) regular: Option<BoundPath>,
    pub(crate) extent: RelationExtent<RelationLabels<RelationLabel>>,
    pub(crate) layer: DependencyLayer,
    pub(crate) polarity: RelationPolarity,
    pub(crate) head: ExecutionEnhancedEndpoint,
    pub(crate) labels: RelationLabels<RelationLabel>,
    pub(crate) edge: Option<CompactString>,
    pub(crate) dependent: ExecutionEnhancedEndpoint,
}

pub(crate) type ParsedNodeConstraint = NodeConstraint<(CompactString, SourceSpan)>;
pub(crate) type ExecutionNodeConstraint = NodeConstraint<ExecutionEnhancedEndpoint>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionGraphBindingDecl {
    Node(CompactString),
    Edge(CompactString),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_spans_preserve_source_identity_and_checked_offsets() {
        let source = SourceId::new(7);
        let span = SourceSpan::new(source, 4..6).expect("u32 offsets must be accepted");

        assert_eq!(span.source(), source);
        assert_eq!(span.byte_range(), 4..6);
        assert!(SourceSpan::new(source, std::ops::Range { start: 6, end: 4 }).is_err());
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn source_spans_reject_offsets_that_do_not_fit_u32() {
        let source = SourceId::new(0);
        let out_of_range = usize::try_from(u32::MAX).expect("u32 fits usize") + 1;

        assert!(SourceSpan::new(source, 0..out_of_range).is_err());
    }

    /// The unresolved form never escapes the parsed layer.
    ///
    /// `AttrValueType` is public and serde-serialized; a variant meaning "not
    /// resolved yet" would leak a transient compiler state into the published
    /// type. `ParsedAttrValue` carries it instead, and binding is the seam that
    /// removes it.
    #[test]
    fn a_parsed_attribute_can_defer_a_set_reference() {
        let deferred = ParsedAttrValue::Set {
            name: "CONTENT".into(),
            negated: true,
            span: SourceSpan::new(SourceId::new(0), 0..0).expect("test span must be valid"),
        };
        match deferred {
            ParsedAttrValue::Set { name, negated, .. } => {
                assert_eq!(name, "CONTENT");
                assert!(
                    negated,
                    "`not in` is recorded at the reference, not the declaration"
                );
            }
            ParsedAttrValue::Resolved(_)
            | ParsedAttrValue::SetAny { .. }
            | ParsedAttrValue::Near { .. }
            | ParsedAttrValue::ValueVariable { .. }
            | ParsedAttrValue::LiteralParameter { .. } => {
                panic!("constructed the wrong variant")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WitnessSite {
    Inclusion,
    Branch,
    Iteration,
    Assertion {
        reverse: bool,
        occurrence: Option<crate::fsm::AssertionOccurrenceId>,
        previous: bool,
    },
    Variable(AttributeKey),
}
