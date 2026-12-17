//! lingrep patterns matching with an explicit build phase and matcher dispatch.
//!
//! [`FsmBuilder`] accepts named lingrep patterns definitions and produces an immutable
//! [`CompiledCatalog`]. Plain recognition uses the NFA; observable captures and
//! bounded span equality add sentence-local execution plans.

mod binding;
pub mod compiler;
pub mod examples;
pub mod explanation;
mod identity;
pub mod inline;
pub(crate) mod labels;
pub mod matcher;
pub mod metadata_projection;
pub mod policy;
mod policy_drops;
/// Private: its only public surface is [`ProgramStats`] and
/// [`OperationCounters`], re-exported below. `Candidate`, `Decision` and
/// `ExecContext` are the engine's own vocabulary, and a caller holding one
/// could assemble a state the seam never produces.
mod policy_engine;
pub mod policy_program;
/// The per-record explanation trace: opt-in, capacity-bounded, and public
/// so callers can inspect execution traces.
pub mod policy_trace;
mod sentence_matcher;
mod state_machine;
pub mod types;

// Matcher, builder, scheduler, and engine tests live beside the APIs they
// exercise, not in a test module here.

pub use binding::{
    BoundCatalog, BoundExecutionError, BoundExplanationError, SchemaBindError, ScopeWindow,
};
pub use compiler::{
    AttributeReferenceSite, AttributeTestOutcome, CaptureKeyEdit, CatalogAnalysis,
    CatalogDriftReport, CatalogVectors, ClaimSite, CompileError, CompileLimits, CompileOutput,
    CompilerStats, ConsumedToken, ContainedPair, Containment, ContainmentReport,
    DefinitionCoverage, DefinitionExpansion, DefinitionExplanation, DefinitionHits,
    DefinitionInspection, DefinitionOutcome, Diagnostic, DiagnosticCode, DiagnosticLocation,
    DiagnosticSeverity, DiagramCatalog, DiagramError, DriftBody, DriftCarrier, DriftDefinitionKind,
    DriftEntry, ElementLocation, EndpointRepair, ExclusionSite, ExpandError,
    ExpandedDefinitionKind, FormatError, FormatOutcome, FullWidthCharacter, Inspection,
    LexiconProjectionSite, NearQuery, NearTest, NoMatchExplainer, NoMatchOutcome, NoMatchReport,
    PatternBody, PatternDiagram, PatternEdit, PatternSource, RelatedDiagnosticLocation, Relaxation,
    RelaxationOutcome, RelaxedConstraint, RewriteMode, SentenceFilter, SentenceFilterTerm,
    SharedOutputSpan, SimilarityThreshold, StopReason, StoppedAttempt, Unsatisfiable,
    UnsatisfiableKind, WitnessAttribute, WitnessToken, WitnessValue, WordVectors, compile_catalog,
    compile_catalog_for_inspection, compile_catalog_pattern, compile_catalog_selection,
    compile_catalog_with_vectors, expand_pattern_definition, format_pattern_source,
    normalize_expanded_pattern, render_definition_diagram, render_diagnostics,
    render_pattern_error, report_catalog_drift, report_catalog_drift_with_vectors,
    rewrite_pattern_source,
};
pub use examples::{
    ClaimFailure, ClaimFailureKind, ClaimReport, ExampleFailure, ExampleFailureKind, ExampleReport,
    ExampleVerifier, declared_claims, try_verify_analyzed_examples_for,
    try_verify_analyzed_examples_within, try_verify_examples, try_verify_examples_within,
    verify_anchor_claims, verify_examples,
};
pub use explanation::{ExplainedMatch, SentenceExplanation};
pub use identity::{
    COMPILER_SCHEMA_IDENTITY, GRAMMAR_SEMANTICS_REVISION, MATCHER_SEMANTICS_IDENTITY,
    POLICY_SEMANTICS_IDENTITY, catalog_fingerprint, catalog_fingerprint_with_vectors,
};
pub use inline::normalize_inline_pattern;
pub use labels::{LABEL_NAMES_JSON, LabelDeclaration, OutOfSetValues};
pub use matcher::{
    AnalyzerCompatibility, AnchorEvaluator, CatalogAnalyzerConstraint, CompiledCatalog,
    CompiledLexiconDefinition, ContextSegment, ContextWindow, EnhancedMatchError, FsmBuilder,
    LookaroundContext, LookaroundReach, MatchPublicationError, MatchResourceError, PredicateDigest,
    SentenceResource, TokenWindow, WindowKeyField, clear_pools,
};
#[cfg(feature = "bench-instrumentation")]
pub use matcher::{
    AssertionMetrics, ExecutionMetrics, SpawnAtomOperator, SpawnCandidateAccumulator,
    SpawnCandidateCatalogMetrics, SpawnCandidateShapeEffect, SpawnPredicateShapeMetric,
    SpawnSafeAtomMetric,
};
pub use policy::{
    AnchorError, AnchorPositions, AnchorResolutionError, AnchorSetDigest, CatalogPolicy,
    CatalogPolicyParts, CompiledGuard, GroupBy, KeyComponent, KeyProjection, KeyTarget,
    LexicalProjectedKeyField, LexicalProjectedKeyValue, NestingClaim, NestingEntry, PatternPolicy,
    PolicyStats, ProjectedKeyField, PublishedRecord, RENDERER_REGISTRY, RecordView,
    SubstituteTarget, TagSource, Terminal, TransformOp, apply_policy, apply_policy_records,
    project_key, strip_hidden,
};
pub use policy_drops::{
    PolicyDropCause, PolicyDropReport, PolicyDropRow, PolicyDropStatement, PolicyStatementSource,
};
pub use policy_engine::{OperationCounters, ProgramStats};
pub use policy_trace::{PolicyTrace, TracedOutcome, TracedRecord};
pub use sentence_matcher::{BoundSentenceMatcher, SentenceMatcher};
pub use types::*;
