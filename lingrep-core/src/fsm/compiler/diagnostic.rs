use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::ops::Range;
use std::sync::Arc;

/// Stable machine-readable categories for lingrep patterns compiler diagnostics.
///
/// The enum order is the diagnostic-code sort order used when the compiler
/// reports multiple independent failures at one source location.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticCode {
    Syntax,
    UnknownNode,
    DuplicateDefinition,
    UndefinedReference,
    /// A `near` test that cannot be resolved: no word-vector table was
    /// supplied, or the table has no vector for the test's word.
    WordVectorUnavailable,
    /// A `near` test whose word-vector table could not be read.
    WordVectorTableUnreadable,
    ReferenceCycle,
    InvalidRegex,
    InvalidQuantifier,
    InvalidCaptureProjection,
    DuplicateCapture,
    IncompleteCaptureAlternation,
    UndefinedCapture,
    AttributeKindConflict,
    ForwardCaptureReference,
    CaptureOutOfScope,
    CaptureNotDefinitelyAssigned,
    /// `any_order` with fewer than two node operands.
    AnyOrderTooFewOperands,
    /// An `any_order` operand that is not a named capture.
    AnyOrderOperandMustBeCapture,
    /// An `any_order` node capture whose body is not statically one token.
    AnyOrderOperandNotSingleToken,
    /// An `any_order` node capture whose body declares another capture.
    AnyOrderNestedCapture,
    /// An `any_order` whose permutation count exceeds the existing expansion
    /// work budget.
    AnyOrderTooComplex,
    CaptureInsideLookaround,
    SpanEqualityInsideLookaround,
    /// An intersection inside a lookaround body; the reverse nesting is supported.
    IntersectionInsideLookaround,
    /// A `within=` lookaround whose body has no maximum width or contains
    /// another lookaround.
    ScopedLookaroundUnsupported,
    /// A `skip:` on a definition that the rewrite does not support: a fragment, a
    /// lexicon, or a pattern that references a definition or uses `same_as`.
    SkipUnsupported,
    /// A capture inside an operand of `&`.
    CaptureInsideIntersection,
    /// A `same_as` inside an operand of `&`.
    SpanEqualityInsideIntersection,
    /// An `&` whose operands cannot match a span of the same length.
    ///
    /// Sound but incomplete by construction: disjoint width intervals prove
    /// the intersection empty, and overlapping intervals prove nothing.
    EmptyIntersection,
    BackreferencedCaptureNullable,
    BackreferencedCaptureUnbounded,
    BackreferencedCaptureTooWide,
    MultipleBackreferencedCaptures,
    UnboundedSpanEqualityRepeat,
    NullablePattern,
    NullableRepeat,
    NullableUnboundedRepeat,
    DefinitionDropped,
    /// A `fragment` that no pattern references; non-fatal because fragments do not emit.
    UnusedFragment,
    /// A literal value that is not in Unicode NFC, compiled as its NFC form
    /// so that it compares equal to NFC-normalized corpus text.
    NormalizedLiteral,
    /// A regex whose source is not in Unicode NFC. Reported and compiled as
    /// written, because normalizing a regex can change its meaning.
    RegexNotNfc,
    /// A `text` literal that the `text` key fold changes. It matches as its
    /// folded form on a corpus whose `text` is that key, and as written on
    /// any other.
    FoldedLiteral,
    /// A regex on `text` containing a character that the `text` key fold
    /// changes. Reported and compiled as written.
    RegexNotFolded,
    /// A `set` that no reachable definition references.
    UnusedSet,
    /// A `test` that no reachable definition references.
    UnusedTest,
    /// A token test whose disjunctive normal form exceeds the branch budget.
    TokenTestTooComplex,
    /// A token test whose substituted `test` references exceed the resolved-node
    /// budget before DNF distribution.
    TokenTestExpansionTooLarge,
    /// An example or counterexample has invalid metadata. Matching can proceed.
    UnverifiableExamples,
    /// A recognized result-policy declaration with an invalid value (such as a
    /// malformed `admit` `terminal:` mapping or non-list `transform:`).
    InvalidPolicyValue,
    InvalidInterpretation,
    /// An unrecognized metadata key within one edit of a recognized
    /// result-policy key; non-fatal because free-form metadata is allowed.
    SuspiciousPolicyKey,
    /// A non-fatal policy declaration that selects no publishable definition.
    IneffectivePolicy,
    /// A non-fatal policy value outside the compiler's plausibility bounds.
    ImplausiblePolicyValue,
    /// A `partition:` argument on a policy verb other than `resolve`.
    PartitionOnNonResolve,
    /// A selected definition has a non-string value for a `resolve` partition key.
    PartitionKeyNotString,
    /// A catalog-level `anchor:` declaration that cannot be compiled into a
    /// derived sentence anchor (malformed mapping, duplicate name, missing or
    /// pattern-visible `exclude`, or unsupported `exclude` body).
    InvalidAnchorDeclaration,
    /// A declared anchor that no `admit` references; non-fatal.
    UnreferencedAnchor,
    /// A malformed or missing `max_nesting:` claim on an anchor's `exclude`
    /// fragment, or a claim on a fragment that is not an anchor's `exclude`.
    InvalidNestingClaim,
    /// A `render:` value naming an unregistered renderer; the renderer registry
    /// is empty.
    UnknownRenderer,
    /// A capture reference in publication policy resolves to zero or multiple
    /// capture declarations in the definition's scope.
    AmbiguousCaptureReference,
    /// An attribute is projected from a capture that can cover multiple tokens.
    MultiTokenCaptureProjection,
    /// A whole-match key projection on a definition not proven to consume
    /// exactly one token.
    MultiTokenMatchProjection,
    /// A source-authored definition in a namespace reserved for
    /// compiler-synthesized emitters.
    ReservedName,
    /// An unquoted attribute value or set member contains a raw `|`; escape a literal pipe or separate disjunction operands with spaces.
    PipeInBareValue,
    /// An unquoted attribute value or `set` member wrapped in double quotes;
    /// write literal quotes as `\u0022`.
    QuotedAttributeValue,
    /// A definition changed a bundled annotation without an explicit `override`.
    BundleOverrideRequired,
    /// A `key: none` annotation for a key that no `defaults` block supplies.
    UnsetWithoutDefault,
    /// A `none` metadata value outside the top level of a per-definition
    /// annotation (such as inside a list, map, or `defaults` block).
    UnsetOutsideAnnotation,
    /// A duplicate `group` declaration in the `%` group namespace.
    DuplicateGroupDefinition,
    /// A literal `groups:` entry that names a derived `group`.
    LiteralEntryForDerivedGroup,
    /// A `where` clause on a `fragment` definition.
    WhereOnFragment,
    /// A `where` operand naming no capture in the definition's materialized
    /// expression.
    WhereCaptureUndefined,
    /// A `where` operand whose capture is not statically exactly one token wide.
    WhereCaptureNotSingleToken,
    /// Both operands of one `where` constraint naming the same capture.
    WhereSelfEdge,
    /// A `where` label set repeats a term.
    DuplicateRelationLabel,
    /// A `where` label term (typically from a `set`) that is not a valid
    /// relation label.
    InvalidRelationLabel,
    /// Two `where` constraints on the same dependent capture with disjoint
    /// label sets.
    WhereContradictoryLabels,
    /// Positive and negative anonymous edge existence constraints on the same
    /// head with overlapping label predicates.
    WhereContradictoryExistence,
    /// Two `where` operands bound only in mutually exclusive branches of a
    /// single-entry alternation.
    WhereExclusiveCaptures,
    /// An enhanced graph binding reuses a surface or graph binding name.
    EnhancedGraphBindingDuplicate,
    /// An enhanced endpoint names neither a surface capture nor a graph binding.
    EnhancedGraphBindingUndefined,
    /// An enhanced graph component has no exact-width-one surface anchor.
    EnhancedGraphComponentUnanchored,
    /// An invalid endpoint in a `where` relation. An anonymous endpoint or
    /// token test is allowed only as the dependent of a basic edge without a
    /// graph-node binder. A basic relation cannot use `basic_head(…)`, and a
    /// basic edge can introduce at most one graph-node binder.
    InvalidRelationEndpoint,
    /// An invalid modifier in a `where` relation. Use `as $edge` on positive
    /// enhanced edges and `first` or `last` on basic paths.
    InvalidRelationModifier,
    LimitExceeded,
    /// An attribute literal outside the label set that the file's `labels:`
    /// entry declares for that attribute.
    LabelOutsideDeclaredSet,
}

impl DiagnosticCode {
    /// Returns the stable presentation name used at application boundaries.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Syntax => "Syntax",
            Self::UnknownNode => "UnknownNode",
            Self::WhereOnFragment => "WhereOnFragment",
            Self::WhereCaptureUndefined => "WhereCaptureUndefined",
            Self::WhereCaptureNotSingleToken => "WhereCaptureNotSingleToken",
            Self::WhereSelfEdge => "WhereSelfEdge",
            Self::DuplicateRelationLabel => "DuplicateRelationLabel",
            Self::InvalidRelationLabel => "InvalidRelationLabel",
            Self::WhereContradictoryLabels => "WhereContradictoryLabels",
            Self::WhereContradictoryExistence => "WhereContradictoryExistence",
            Self::WhereExclusiveCaptures => "WhereExclusiveCaptures",
            Self::EnhancedGraphBindingDuplicate => "EnhancedGraphBindingDuplicate",
            Self::EnhancedGraphBindingUndefined => "EnhancedGraphBindingUndefined",
            Self::EnhancedGraphComponentUnanchored => "EnhancedGraphComponentUnanchored",
            Self::InvalidRelationEndpoint => "InvalidRelationEndpoint",
            Self::InvalidRelationModifier => "InvalidRelationModifier",
            Self::DuplicateDefinition => "DuplicateDefinition",
            Self::UndefinedReference => "UndefinedReference",
            Self::WordVectorUnavailable => "WordVectorUnavailable",
            Self::WordVectorTableUnreadable => "WordVectorTableUnreadable",
            Self::ReferenceCycle => "ReferenceCycle",
            Self::InvalidRegex => "InvalidRegex",
            Self::InvalidQuantifier => "InvalidQuantifier",
            Self::InvalidCaptureProjection => "InvalidCaptureProjection",
            Self::DuplicateCapture => "DuplicateCapture",
            Self::IncompleteCaptureAlternation => "IncompleteCaptureAlternation",
            Self::UndefinedCapture => "UndefinedCapture",
            Self::AttributeKindConflict => "AttributeKindConflict",
            Self::ForwardCaptureReference => "ForwardCaptureReference",
            Self::CaptureOutOfScope => "CaptureOutOfScope",
            Self::CaptureNotDefinitelyAssigned => "CaptureNotDefinitelyAssigned",
            Self::AnyOrderTooFewOperands => "AnyOrderTooFewOperands",
            Self::AnyOrderOperandMustBeCapture => "AnyOrderOperandMustBeCapture",
            Self::AnyOrderOperandNotSingleToken => "AnyOrderOperandNotSingleToken",
            Self::AnyOrderNestedCapture => "AnyOrderNestedCapture",
            Self::AnyOrderTooComplex => "AnyOrderTooComplex",
            Self::CaptureInsideLookaround => "CaptureInsideLookaround",
            Self::SpanEqualityInsideLookaround => "SpanEqualityInsideLookaround",
            Self::IntersectionInsideLookaround => "IntersectionInsideLookaround",
            Self::ScopedLookaroundUnsupported => "ScopedLookaroundUnsupported",
            Self::SkipUnsupported => "SkipUnsupported",
            Self::CaptureInsideIntersection => "CaptureInsideIntersection",
            Self::SpanEqualityInsideIntersection => "SpanEqualityInsideIntersection",
            Self::EmptyIntersection => "EmptyIntersection",
            Self::BackreferencedCaptureNullable => "BackreferencedCaptureNullable",
            Self::BackreferencedCaptureUnbounded => "BackreferencedCaptureUnbounded",
            Self::BackreferencedCaptureTooWide => "BackreferencedCaptureTooWide",
            Self::MultipleBackreferencedCaptures => "MultipleBackreferencedCaptures",
            Self::UnboundedSpanEqualityRepeat => "UnboundedSpanEqualityRepeat",
            Self::NullablePattern => "NullablePattern",
            Self::NullableRepeat => "NullableRepeat",
            Self::NullableUnboundedRepeat => "NullableUnboundedRepeat",
            Self::DefinitionDropped => "DefinitionDropped",
            Self::UnusedFragment => "UnusedFragment",
            Self::NormalizedLiteral => "NormalizedLiteral",
            Self::RegexNotNfc => "RegexNotNfc",
            Self::FoldedLiteral => "FoldedLiteral",
            Self::RegexNotFolded => "RegexNotFolded",
            Self::UnusedSet => "UnusedSet",
            Self::UnusedTest => "UnusedTest",
            Self::TokenTestTooComplex => "TokenTestTooComplex",
            Self::TokenTestExpansionTooLarge => "TokenTestExpansionTooLarge",
            Self::UnverifiableExamples => "UnverifiableExamples",
            Self::InvalidPolicyValue => "InvalidPolicyValue",
            Self::InvalidInterpretation => "InvalidInterpretation",
            Self::SuspiciousPolicyKey => "SuspiciousPolicyKey",
            Self::IneffectivePolicy => "IneffectivePolicy",
            Self::ImplausiblePolicyValue => "ImplausiblePolicyValue",
            Self::PartitionOnNonResolve => "PartitionOnNonResolve",
            Self::PartitionKeyNotString => "PartitionKeyNotString",
            Self::InvalidAnchorDeclaration => "InvalidAnchorDeclaration",
            Self::UnreferencedAnchor => "UnreferencedAnchor",
            Self::InvalidNestingClaim => "InvalidNestingClaim",
            Self::UnknownRenderer => "UnknownRenderer",
            Self::AmbiguousCaptureReference => "AmbiguousCaptureReference",
            Self::MultiTokenCaptureProjection => "MultiTokenCaptureProjection",
            Self::MultiTokenMatchProjection => "MultiTokenMatchProjection",
            Self::ReservedName => "ReservedName",
            Self::PipeInBareValue => "PipeInBareValue",
            Self::QuotedAttributeValue => "QuotedAttributeValue",
            Self::BundleOverrideRequired => "BundleOverrideRequired",
            Self::UnsetWithoutDefault => "UnsetWithoutDefault",
            Self::UnsetOutsideAnnotation => "UnsetOutsideAnnotation",
            Self::DuplicateGroupDefinition => "DuplicateGroupDefinition",
            Self::LiteralEntryForDerivedGroup => "LiteralEntryForDerivedGroup",
            Self::LimitExceeded => "LimitExceeded",
            Self::LabelOutsideDeclaredSet => "LabelOutsideDeclaredSet",
        }
    }
}

impl Display for DiagnosticCode {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Whether a diagnostic prevents compilation from producing a matcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

/// A source location that owns its display data and never borrows lingrep patterns text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiagnosticLocation {
    source_name: Arc<str>,
    byte_range: Range<usize>,
    line: usize,
    column: usize,
}

impl DiagnosticLocation {
    /// Creates a source location with caller-owned display data.
    pub fn new(
        source_name: impl Into<String>,
        byte_range: Range<usize>,
        line: usize,
        column: usize,
    ) -> Self {
        Self::with_source_label(Arc::from(source_name.into()), byte_range, line, column)
    }

    pub(crate) fn with_source_label(
        source_name: Arc<str>,
        byte_range: Range<usize>,
        line: usize,
        column: usize,
    ) -> Self {
        Self {
            source_name,
            byte_range,
            line,
            column,
        }
    }

    /// Returns the caller-supplied display name of the source.
    pub fn source_name(&self) -> &str {
        self.source_name.as_ref()
    }

    /// Returns the primary byte range in the source.
    pub fn byte_range(&self) -> Range<usize> {
        self.byte_range.clone()
    }

    /// Returns the one-based source line of the diagnostic.
    pub fn line(&self) -> usize {
        self.line
    }

    /// Returns the one-based source column of the diagnostic.
    pub fn column(&self) -> usize {
        self.column
    }
}

/// An auxiliary location associated with a primary compiler diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelatedDiagnosticLocation {
    location: DiagnosticLocation,
    message: String,
}

impl RelatedDiagnosticLocation {
    /// Creates an auxiliary source location and its explanatory message.
    pub fn new(location: DiagnosticLocation, message: impl Into<String>) -> Self {
        Self {
            location,
            message: message.into(),
        }
    }

    /// Returns the related location.
    pub fn location(&self) -> &DiagnosticLocation {
        &self.location
    }

    /// Returns the explanatory message for the related location.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Context required to render a dependency repair in the caller's language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndpointRepair {
    BindOrTest { name: String },
    CaptureWord { name: String },
    DeclareFirst { name: String },
    SingleWord { width: String },
}

impl Display for EndpointRepair {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::BindOrTest { name } => write!(
                f,
                "`${name}` is unbound. Replace it with `{name}:[]` for one match per assignment, or `_` to test existence once per body match without binding a word."
            ),
            Self::CaptureWord { name } => write!(
                f,
                "`${name}` is unbound. Use a one-word capture in the pattern, such as `{name}:[]`, or correct the name."
            ),
            Self::DeclareFirst { name } => write!(
                f,
                "Graph binding `${name}` is bound by a constraint that depends on this one. Start one of these constraints from a pattern capture or from a node bound outside the cycle."
            ),
            Self::SingleWord { width } => write!(
                f,
                "This endpoint must capture exactly one token (inferred width {width}). Capture just the word used in the relation and keep the rest outside the capture."
            ),
        }
    }
}

/// A structured lingrep patterns compiler diagnostic.
///
/// Callers must use [`Self::code`] rather than matching presentation text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    code: DiagnosticCode,
    severity: DiagnosticSeverity,
    location: DiagnosticLocation,
    related_locations: Vec<RelatedDiagnosticLocation>,
    pub message: String,
    endpoint_repair: Option<Box<EndpointRepair>>,
}

impl Diagnostic {
    /// Creates an error diagnostic at a self-contained source location.
    pub fn error(
        code: DiagnosticCode,
        source_name: impl Into<String>,
        byte_range: Range<usize>,
        message: impl Into<String>,
        line: usize,
        column: usize,
    ) -> Self {
        Self::new(
            code,
            DiagnosticSeverity::Error,
            DiagnosticLocation::new(source_name, byte_range, line, column),
            message,
        )
    }

    pub(crate) fn error_with_source_label(
        code: DiagnosticCode,
        source_name: Arc<str>,
        byte_range: Range<usize>,
        message: impl Into<String>,
        line: usize,
        column: usize,
    ) -> Self {
        Self::new(
            code,
            DiagnosticSeverity::Error,
            DiagnosticLocation::with_source_label(source_name, byte_range, line, column),
            message,
        )
    }

    /// Creates a warning diagnostic at a self-contained source location.
    pub fn warning(
        code: DiagnosticCode,
        source_name: impl Into<String>,
        byte_range: Range<usize>,
        message: impl Into<String>,
        line: usize,
        column: usize,
    ) -> Self {
        Self::new(
            code,
            DiagnosticSeverity::Warning,
            DiagnosticLocation::new(source_name, byte_range, line, column),
            message,
        )
    }

    pub(crate) fn warning_with_source_label(
        code: DiagnosticCode,
        source_name: Arc<str>,
        byte_range: Range<usize>,
        message: impl Into<String>,
        line: usize,
        column: usize,
    ) -> Self {
        Self::new(
            code,
            DiagnosticSeverity::Warning,
            DiagnosticLocation::with_source_label(source_name, byte_range, line, column),
            message,
        )
    }

    pub fn endpoint_repair(&self) -> Option<&EndpointRepair> {
        self.endpoint_repair.as_deref()
    }

    pub(super) fn with_endpoint_repair(mut self, repair: EndpointRepair) -> Self {
        self.endpoint_repair = Some(Box::new(repair));
        self
    }

    /// Returns the stable machine-readable diagnostic code.
    pub fn code(&self) -> DiagnosticCode {
        self.code
    }

    /// Returns whether the diagnostic prevents compilation.
    pub fn severity(&self) -> DiagnosticSeverity {
        self.severity
    }

    /// Returns the primary source location.
    pub fn location(&self) -> &DiagnosticLocation {
        &self.location
    }

    /// Returns the optional related source locations.
    pub fn related_locations(&self) -> &[RelatedDiagnosticLocation] {
        &self.related_locations
    }

    /// Adds an explanatory related source location.
    #[must_use]
    pub fn with_related_location(mut self, related_location: RelatedDiagnosticLocation) -> Self {
        self.related_locations.push(related_location);
        self
    }

    pub(crate) fn new(
        code: DiagnosticCode,
        severity: DiagnosticSeverity,
        location: DiagnosticLocation,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            severity,
            location,
            related_locations: Vec::new(),
            endpoint_repair: None,
            message: message.into(),
        }
    }
}

/// A full-width character that a Japanese IME types where lingrep patterns
/// syntax has its ASCII counterpart: U+FF01 to U+FF5E, or the ideographic
/// space U+3000.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FullWidthCharacter {
    /// Byte offset of the character in the searched text.
    pub offset: usize,
    pub found: char,
    pub ascii: char,
}

impl FullWidthCharacter {
    /// Returns the first full-width character in `text`.
    #[must_use]
    pub fn first_in(text: &str) -> Option<Self> {
        text.char_indices().find_map(|(offset, found)| {
            let ascii = match u32::from(found) {
                0x3000 => ' ',
                code @ 0xFF01..=0xFF5E => char::from_u32(code - 0xFEE0)?,
                _ => return None,
            };
            Some(Self {
                offset,
                found,
                ascii,
            })
        })
    }

    /// The note that a syntax diagnostic attaches at this character.
    #[must_use]
    pub fn note(&self) -> String {
        let code = u32::from(self.found);
        if self.ascii == ' ' {
            format!(
                "`{}` (U+{code:04X}) is a full-width space; write an ASCII space instead",
                self.found
            )
        } else {
            format!(
                "`{}` (U+{code:04X}) is full-width; write the ASCII `{}` instead",
                self.found, self.ascii
            )
        }
    }
}

/// A structured failure at the lingrep patterns compilation boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError {
    pub diagnostics: Vec<Diagnostic>,
}

impl CompileError {
    pub(crate) fn new(source_name: &str, message: impl Display) -> Self {
        Self::from_diagnostics(vec![Diagnostic::error(
            DiagnosticCode::Syntax,
            source_name,
            0..0,
            format!("{source_name}: {message}"),
            1,
            1,
        )])
    }

    pub(crate) fn new_with_source_label(source_name: Arc<str>, message: impl Display) -> Self {
        Self::from_diagnostics(vec![Diagnostic::error_with_source_label(
            DiagnosticCode::Syntax,
            source_name,
            0..0,
            message.to_string(),
            1,
            1,
        )])
    }

    pub(crate) fn from_diagnostics(mut diagnostics: Vec<Diagnostic>) -> Self {
        diagnostics.sort_by(|left, right| {
            left.location
                .source_name
                .cmp(&right.location.source_name)
                .then_with(|| {
                    left.location
                        .byte_range
                        .start
                        .cmp(&right.location.byte_range.start)
                })
                .then_with(|| {
                    left.location
                        .byte_range
                        .end
                        .cmp(&right.location.byte_range.end)
                })
                .then_with(|| left.code.cmp(&right.code))
                .then_with(|| left.message.cmp(&right.message))
        });
        Self { diagnostics }
    }
}

impl Display for CompileError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut diagnostics = self.diagnostics.iter();
        if let Some(first) = diagnostics.next() {
            formatter.write_str(&first.message)?;
        }
        for diagnostic in diagnostics {
            write!(formatter, "\n{}", diagnostic.message)?;
        }
        Ok(())
    }
}

impl Error for CompileError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations_are_self_contained() {
        let diagnostic = Diagnostic::error(
            DiagnosticCode::UndefinedReference,
            "x.lx",
            4..6,
            "undefined @x",
            1,
            5,
        );

        assert_eq!(diagnostic.code(), DiagnosticCode::UndefinedReference);
        assert_eq!(diagnostic.location().source_name(), "x.lx");
        assert_eq!(diagnostic.location().byte_range(), 4..6);
        assert_eq!(diagnostic.location().line(), 1);
        assert_eq!(diagnostic.location().column(), 5);
    }

    #[test]
    fn diagnostic_codes_are_stable_independent_of_message_text() {
        let first = Diagnostic::error(
            DiagnosticCode::InvalidRegex,
            "x.lx",
            0..1,
            "first wording",
            1,
            1,
        );
        let second = Diagnostic::error(
            DiagnosticCode::InvalidRegex,
            "x.lx",
            2..3,
            "second wording",
            1,
            3,
        );

        assert_eq!(first.code(), second.code());
        assert!(DiagnosticCode::Syntax < DiagnosticCode::UndefinedReference);
    }
}
