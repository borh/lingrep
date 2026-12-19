//! Immutable NFA matcher and its mutable pattern-definition builder.

pub(crate) mod assertion;
mod builder;
mod capture;
mod compiled;
mod contract;
mod dense;
mod emit;
mod evaluated;
mod exec;
mod lexicon;
mod lookaround_context;
mod pool;
/// Crate-visible so the result-policy engine can evaluate transform guards
/// through the matcher's own predicate semantics rather than a second
/// implementation of attribute comparison.
pub(crate) mod predicate;
mod program;
pub(crate) mod resource;
pub use resource::{
    EnhancedMatchError, MatchPublicationError, MatchResourceError, SentenceResource,
};
mod spawn;
#[cfg(feature = "bench-instrumentation")]
pub(crate) mod spawn_candidate_metrics;
pub(crate) mod spawn_dispatch;

/// Non-cryptographic hashing for numeric matcher keys and fixed catalog indexes.
pub(crate) type FastBuild = std::hash::BuildHasherDefault<rustc_hash::FxHasher>;

pub use contract::{canonical_matches, canonicalize_matches};

#[cfg(feature = "bench-instrumentation")]
pub use assertion::AssertionMetrics;
pub use builder::FsmBuilder;
pub(crate) use compiled::CompiledCatalogParts;
#[cfg(feature = "bench-instrumentation")]
pub use compiled::ExecutionMetrics;
pub use compiled::{
    AnalyzerCompatibility, AnchorEvaluator, CatalogAnalyzerConstraint, CompiledCatalog,
    CompiledLexiconDefinition, TokenWindow, WindowKeyField,
};
pub(crate) use lexicon::CompiledLexicons;
pub use lookaround_context::{ContextSegment, ContextWindow, LookaroundContext, LookaroundReach};
pub use predicate::PredicateDigest;
#[cfg(feature = "bench-instrumentation")]
pub use spawn_candidate_metrics::{
    SpawnAtomOperator, SpawnCandidateAccumulator, SpawnCandidateCatalogMetrics,
    SpawnCandidateShapeEffect, SpawnPredicateShapeMetric, SpawnSafeAtomMetric,
};

pub use pool::clear_pools;

/// Test catalog declaring a `propositional_end` anchor that excludes trailing punctuation.
#[cfg(test)]
pub(crate) const PUNCT_ANCHOR: &str = concat!(
    "anchor: {name: \"propositional_end\", exclude: \"TRAILING_APPARATUS\"}\n",
    "max_nesting: {depth: 0, witness: [\"これは重要である|。\"], ",
    "divergence: [\"これは重要である|（田中）。\"]}\n",
    "fragment TRAILING_APPARATUS := [upos=PUNCT]+.\n\n",
    "pattern toiu := [text=という].\n\n",
    "policy\n",
    "  admit @toiu terminal: {exact: true, anchor: propositional_end}.\n",
    "end\n",
);

/// Compiles a test catalog under source label `name`, panicking on compile errors.
#[cfg(test)]
pub(crate) fn compile_for_test(name: &str, source: &str) -> CompiledCatalog {
    crate::fsm::compile_catalog(
        crate::fsm::PatternSource::named(name, source),
        crate::fsm::CompileLimits::default(),
    )
    .unwrap_or_else(|error| panic!("fixture must compile: {:?}", error.diagnostics))
    .matcher
}

#[cfg(test)]
mod integration_tests {
    use super::FsmBuilder;
    use crate::fsm::PatternSource;

    #[test]
    fn test_fsm_basic_construction() {
        let mut fsm = FsmBuilder::new();
        let result = fsm.add_definition(PatternSource::named(
            "test.lx",
            "pattern test := [upos=NOUN].",
        ));
        assert!(result.is_ok());
    }
}
