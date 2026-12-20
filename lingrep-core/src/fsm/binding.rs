use super::matcher::resource::OutputBudget;
use compact_str::CompactString;
use std::fmt;

use super::{CompiledCatalog, PredicateDigest};
use crate::execution::{BoundSentenceInput, EnhancedGraphInput};
use crate::fsm::types::Match;
use crate::token_match::{
    AttributeKey, AttributeKind, AttributeLocator, AttributeValueRef, BoundProjection,
    BoundTokenSentence, TokenSchema, TokenSchemaDigest, TokenSequence,
};

/// A lingrep patterns catalog whose symbolic attribute names have been resolved against a
/// concrete token schema.
#[derive(Clone)]
pub struct BoundCatalog {
    pub(crate) compiled: CompiledCatalog,
    projection: BoundProjection,
    unavailable: Box<[AttributeKey]>,
}

impl fmt::Debug for BoundCatalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BoundCatalog")
            .field("projection", &self.projection)
            .field("unavailable", &self.unavailable)
            .finish_non_exhaustive()
    }
}

/// Binding fails for missing dependency-edge attributes or conflicting value kinds; other unavailable attributes bind as absent and are reported by [`BoundCatalog::unavailable_attributes`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SchemaBindError {
    Projection(crate::token_match::TokenSchemaError),
    /// Keys that a `where` clause requires and the schema does not carry.
    MissingKeys(Vec<CompactString>),
    KindMismatch {
        key: AttributeKey,
        expected: AttributeKind,
        actual: AttributeKind,
        location: Option<Box<super::DiagnosticLocation>>,
    },
}

impl SchemaBindError {
    pub fn location(&self) -> Option<&super::DiagnosticLocation> {
        match self {
            Self::KindMismatch { location, .. } => location.as_deref(),
            Self::MissingKeys(_) | Self::Projection(_) => None,
        }
    }

    /// Returns every required symbolic key absent from the target schema.
    #[must_use]
    pub fn missing_keys(&self) -> &[CompactString] {
        match self {
            Self::MissingKeys(keys) => keys,
            Self::KindMismatch { .. } | Self::Projection(_) => &[],
        }
    }
}

impl fmt::Display for SchemaBindError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Projection(error) => error.fmt(formatter),
            Self::MissingKeys(keys) => write!(
                formatter,
                "dependency `where` clauses require {}, which the token schema does not carry",
                keys.join(", ")
            ),
            Self::KindMismatch {
                key,
                expected,
                actual,
                ..
            } => write!(
                formatter,
                "lingrep patterns key `{key}` requires {} values but the token schema declares {}",
                kind_name(*expected),
                kind_name(*actual),
            ),
        }
    }
}

const fn kind_name(kind: AttributeKind) -> &'static str {
    match kind {
        AttributeKind::Scalar => "scalar",
        AttributeKind::StringSet => "string-set",
    }
}

impl std::error::Error for SchemaBindError {}

/// Why bound execution failed for a projected sentence.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum BoundExecutionError {
    #[error("{0}")]
    Resource(#[source] super::MatchResourceError),
    #[error("bound lingrep patterns catalog and token sentence use different schemas")]
    SchemaMismatch {
        expected: TokenSchemaDigest,
        actual: TokenSchemaDigest,
    },
    #[error(
        "bound lingrep patterns catalog requires enhanced graph input that the source did not request"
    )]
    EnhancedGraphNotRequested,
    #[error("enhanced graph word count differs from the bound token sentence")]
    EnhancedGraphWordCountMismatch { expected: usize, actual: usize },
}

impl BoundExecutionError {
    /// Records `sentence` on a per-sentence limit error; other errors are unchanged.
    #[must_use]
    pub fn in_sentence(self, sentence: u64) -> Self {
        match self {
            Self::Resource(error) => Self::Resource(error.in_sentence(sentence)),
            other => other,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BoundExplanationError {
    #[error("{0}")]
    Bound(BoundExecutionError),
    #[error("{0}")]
    Policy(super::policy::AnchorResolutionError),
}

impl CompiledCatalog {
    /// Resolves the catalog's complete attribute projection against one schema.
    pub fn bind(&self, schema: &TokenSchema) -> Result<BoundCatalog, SchemaBindError> {
        self.bind_with_projection(schema, std::iter::empty::<AttributeKey>())
    }

    /// Resolves matching and caller-required publication attributes together.
    pub fn bind_with_projection<I, K>(
        &self,
        schema: &TokenSchema,
        additional: I,
    ) -> Result<BoundCatalog, SchemaBindError>
    where
        I: IntoIterator<Item = K>,
        K: Into<AttributeKey>,
    {
        let mut required: Vec<AttributeKey> = self.required_attributes();
        if self.document_link_requirements().peer_tokens {
            required.extend(crate::token_match::display_surface_attributes(schema));
        }
        required.extend(additional.into_iter().map(Into::into));
        required.sort_unstable();
        required.dedup();
        let (available, unavailable): (Vec<AttributeKey>, Vec<AttributeKey>) = required
            .into_iter()
            .partition(|attribute| schema.kind_for_key(attribute).is_some());
        let missing: Vec<CompactString> = self
            .relation_attributes()
            .iter()
            .filter(|attribute| unavailable.contains(attribute))
            .map(|attribute| CompactString::new(attribute.as_str()))
            .collect();
        if !missing.is_empty() {
            return Err(SchemaBindError::MissingKeys(missing));
        }
        for (key, expected) in self.required_attribute_kinds() {
            // An unavailable key binds as absent, so it has no kind to conflict.
            let Some(actual) = schema.kind_for_key(&key) else {
                continue;
            };
            if actual != expected {
                return Err(SchemaBindError::KindMismatch {
                    location: self
                        .attribute_kind_site(&key, expected)
                        .cloned()
                        .map(Box::new),
                    key,
                    expected,
                    actual,
                });
            }
        }
        let projection = schema
            .bind_projection(available)
            .map_err(SchemaBindError::Projection)?;
        let keep_sentence_filter = self.sentence_filter.as_ref().is_some_and(|filter| {
            !(self.catalog_policy().declared()
                || !self.lexicons().is_empty()
                || filter.clauses().iter().flatten().any(|term| {
                    schema.kind_for_key(term.attribute()) != Some(AttributeKind::Scalar)
                }))
        });
        let compiled = self.bind_for_schema(&projection, keep_sentence_filter);
        Ok(BoundCatalog {
            compiled,
            projection,
            unavailable: unavailable.into_boxed_slice(),
        })
    }
}

impl BoundCatalog {
    /// A necessary sentence condition; passing it does not establish a match.
    #[must_use]
    pub fn sentence_filter(&self) -> Option<&super::SentenceFilter> {
        self.compiled.sentence_filter.as_ref()
    }

    /// Executes one complete bound sentence input.
    pub fn find_matches_input(
        &self,
        input: &BoundSentenceInput,
    ) -> Result<Vec<Match>, BoundExecutionError> {
        self.find_matches_input_with(input, None, &OutputBudget::default())
    }

    pub(crate) fn find_matches_input_with_output(
        &self,
        input: &BoundSentenceInput,
        output: &OutputBudget<'_>,
    ) -> Result<Vec<Match>, BoundExecutionError> {
        self.find_matches_input_with(input, None, output)
    }

    pub(crate) fn find_matches_with_output(
        &self,
        tokens: &BoundTokenSentence,
        output: &OutputBudget<'_>,
    ) -> Result<Vec<Match>, BoundExecutionError> {
        self.validate_tokens(tokens)?;
        if self.compiled.requires_enhanced_graph() {
            return Err(BoundExecutionError::EnhancedGraphNotRequested);
        }
        self.compiled
            .try_find_matches_with(
                &BoundExecutionTokens {
                    tokens,
                    projection: &self.projection,
                },
                None,
                None,
                output,
            )
            .map_err(BoundExecutionError::Resource)
    }

    /// Executes one bound sentence input whose `within=` lookarounds of each
    /// listed scope may match the tokens of the inputs that precede and
    /// follow it in that scope, in document order.
    pub fn find_matches_input_in_windows(
        &self,
        input: &BoundSentenceInput,
        windows: &[ScopeWindow<'_>],
    ) -> Result<Vec<Match>, BoundExecutionError> {
        let tokens = self.window_tokens(windows)?;
        self.find_matches_input_with(
            input,
            Some(&window_context(&tokens)),
            &OutputBudget::default(),
        )
    }

    pub(crate) fn find_matches_input_in_windows_with_output(
        &self,
        input: &BoundSentenceInput,
        windows: &[ScopeWindow<'_>],
        output: &OutputBudget<'_>,
    ) -> Result<Vec<Match>, BoundExecutionError> {
        let tokens = self.window_tokens(windows)?;
        self.find_matches_input_with(input, Some(&window_context(&tokens)), output)
    }

    /// Explains one bound sentence input as
    /// [`CompiledCatalog::try_explain_sentence_in_context`] does, over the
    /// windows and enhanced graph that [`Self::find_matches_input_in_windows`] reads.
    ///
    /// # Errors
    ///
    /// Returns an error when an input does not match this catalog's schema, or
    /// the result policy cannot resolve an anchor.
    pub fn explain_input_in_windows(
        &self,
        input: &BoundSentenceInput,
        windows: &[ScopeWindow<'_>],
    ) -> Result<super::SentenceExplanation, BoundExplanationError> {
        self.validate_tokens(input.words())
            .map_err(BoundExplanationError::Bound)?;
        let tokens = self
            .window_tokens(windows)
            .map_err(BoundExplanationError::Bound)?;
        let context = window_context(&tokens);
        let canonical = self
            .find_matches_input_with(input, Some(&context), &OutputBudget::default())
            .map_err(BoundExplanationError::Bound)?;
        self.compiled
            .explain_candidates(
                &BoundExecutionTokens {
                    tokens: input.words(),
                    projection: &self.projection,
                },
                canonical,
            )
            .map_err(BoundExplanationError::Policy)
    }

    fn window_tokens<'a>(
        &'a self,
        windows: &[ScopeWindow<'a>],
    ) -> Result<Vec<WindowTokens<'a>>, BoundExecutionError> {
        let mut tokens = Vec::with_capacity(windows.len());
        for (scope, before, after) in windows {
            if before.is_empty() && after.is_empty() {
                continue;
            }
            for neighbour in before.iter().chain(*after) {
                self.validate_tokens(neighbour.words())?;
            }
            tokens.push((
                *scope,
                bound_tokens(&self.projection, before),
                bound_tokens(&self.projection, after),
            ));
        }
        Ok(tokens)
    }

    fn find_matches_input_with(
        &self,
        input: &BoundSentenceInput,
        context: Option<&crate::fsm::LookaroundContext<'_, BoundExecutionTokens<'_>>>,
        output: &OutputBudget<'_>,
    ) -> Result<Vec<Match>, BoundExecutionError> {
        self.validate_tokens(input.words())?;
        let tokens = BoundExecutionTokens {
            tokens: input.words(),
            projection: &self.projection,
        };
        self.compiled
            .try_find_matches_with(&tokens, self.input_graph(input)?, context, output)
            .map_err(BoundExecutionError::Resource)
    }

    /// Replay the positive dependency paths of a raw match from this input.
    /// Each route runs from the left endpoint to the right in clause order.
    ///
    /// # Errors
    /// Returns a binding error for incompatible inputs or a resource error
    /// when reconstructing the selected routes exceeds the sentence budget.
    pub fn dependency_routes(
        &self,
        input: &BoundSentenceInput,
        raw: &Match,
    ) -> Result<Vec<Vec<crate::corpus::conllu::EnhancedNodeId>>, BoundExecutionError> {
        self.validate_tokens(input.words())?;
        let tokens = BoundExecutionTokens {
            tokens: input.words(),
            projection: &self.projection,
        };
        self.compiled
            .dependency_routes(&tokens, self.input_graph(input)?, raw)
            .map_err(BoundExecutionError::Resource)
    }

    fn input_graph<'a>(
        &self,
        input: &'a BoundSentenceInput,
    ) -> Result<Option<&'a crate::corpus::conllu::EnhancedGraph>, BoundExecutionError> {
        if !self.compiled.requires_enhanced_graph() {
            return Ok(None);
        }
        let EnhancedGraphInput::Observation(observation) = input.enhanced_graph() else {
            return Err(BoundExecutionError::EnhancedGraphNotRequested);
        };
        let graph = observation.complete();
        if let Some(graph) = graph
            && graph.word_count() != input.words().len()
        {
            return Err(BoundExecutionError::EnhancedGraphWordCountMismatch {
                expected: input.words().len(),
                actual: graph.word_count(),
            });
        }
        Ok(graph)
    }

    #[must_use]
    pub fn requires_enhanced_graph(&self) -> bool {
        self.compiled.requires_enhanced_graph()
    }

    /// Returns the schema-local dense projection used by this catalog.
    #[must_use]
    pub fn projection(&self) -> &BoundProjection {
        &self.projection
    }

    /// Sorted referenced attributes that the bound schema does not carry.
    ///
    /// Each unavailable attribute binds as absent on every token: positive tests
    /// and absence-sensitive exclusions (`!=`, `!~`, `not in`) match no token,
    /// while the complement `!(…)` holds on every token. Callers report these
    /// attributes as diagnostics rather than treating them as binding errors.
    #[must_use]
    pub fn unavailable_attributes(&self) -> &[AttributeKey] {
        &self.unavailable
    }

    /// Returns the structural digest of the bound catalog's predicates.
    #[must_use]
    pub fn predicate_digest(&self) -> PredicateDigest {
        self.compiled.predicate_digest()
    }

    pub fn catalog_policy(&self) -> &crate::fsm::CatalogPolicy {
        self.compiled.catalog_policy()
    }

    pub fn anchor_evaluator(&self) -> crate::fsm::AnchorEvaluator<'_> {
        self.compiled.anchor_evaluator()
    }

    /// Checks the schema identity before any token execution begins.
    pub fn validate_tokens(&self, tokens: &BoundTokenSentence) -> Result<(), BoundExecutionError> {
        let expected = self.projection.schema_digest();
        let actual = tokens.schema_digest();
        if expected != actual {
            return Err(BoundExecutionError::SchemaMismatch { expected, actual });
        }
        Ok(())
    }

    /// Executes this catalog after validating the sentence schema.
    pub fn find_matches(
        &self,
        tokens: &BoundTokenSentence,
    ) -> Result<Vec<Match>, BoundExecutionError> {
        self.validate_tokens(tokens)?;
        self.compiled
            .try_find_matches(&BoundExecutionTokens {
                tokens,
                projection: &self.projection,
            })
            .map_err(BoundExecutionError::Resource)
    }

    /// Runs schema-bound matching while collecting benchmark execution work.
    #[cfg(feature = "bench-instrumentation")]
    pub fn find_matches_with_execution_metrics(
        &self,
        tokens: &BoundTokenSentence,
    ) -> Result<(Vec<Match>, super::ExecutionMetrics), BoundExecutionError> {
        self.validate_tokens(tokens)?;
        Ok(self
            .compiled
            .find_matches_with_execution_metrics(&BoundExecutionTokens {
                tokens,
                projection: &self.projection,
            }))
    }

    /// Runs schema-bound matching while collecting benchmark assertion work.
    #[cfg(feature = "bench-instrumentation")]
    pub fn find_matches_with_assertion_metrics(
        &self,
        tokens: &BoundTokenSentence,
    ) -> Result<(Vec<Match>, super::AssertionMetrics), BoundExecutionError> {
        self.validate_tokens(tokens)?;
        Ok(self
            .compiled
            .find_matches_with_assertion_metrics(&BoundExecutionTokens {
                tokens,
                projection: &self.projection,
            }))
    }
}

/// One scope and the inputs before and after a sentence in its window.
pub type ScopeWindow<'a> = (
    &'a crate::fsm::LookaroundScope,
    &'a [BoundSentenceInput],
    &'a [BoundSentenceInput],
);

type WindowTokens<'a> = (
    &'a crate::fsm::LookaroundScope,
    Vec<BoundExecutionTokens<'a>>,
    Vec<BoundExecutionTokens<'a>>,
);

fn window_context<'a, 'b>(
    tokens: &'a [WindowTokens<'b>],
) -> crate::fsm::LookaroundContext<'a, BoundExecutionTokens<'b>> {
    crate::fsm::LookaroundContext {
        windows: tokens
            .iter()
            .map(|(scope, before, after)| {
                (
                    (*scope).clone(),
                    crate::fsm::ContextWindow {
                        before: whole_segments(before),
                        after: whole_segments(after),
                    },
                )
            })
            .collect(),
    }
}

fn bound_tokens<'a>(
    projection: &'a BoundProjection,
    inputs: &'a [BoundSentenceInput],
) -> Vec<BoundExecutionTokens<'a>> {
    inputs
        .iter()
        .map(|input| BoundExecutionTokens {
            tokens: input.words(),
            projection,
        })
        .collect()
}

fn whole_segments<'a, 'b>(
    sentences: &'a [BoundExecutionTokens<'b>],
) -> Vec<crate::fsm::ContextSegment<'a, BoundExecutionTokens<'b>>> {
    sentences
        .iter()
        .map(|tokens| crate::fsm::ContextSegment {
            tokens,
            range: 0..tokens.len(),
        })
        .collect()
}

struct BoundExecutionTokens<'a> {
    tokens: &'a BoundTokenSentence,
    projection: &'a BoundProjection,
}

impl TokenSequence for BoundExecutionTokens<'_> {
    fn document_links(&self) -> Option<&crate::corpus::document_relations::SentenceRelationLinks> {
        self.tokens.document_links()
    }

    fn spans(&self) -> &[crate::token_match::SentenceSpan] {
        self.tokens.spans()
    }

    fn len(&self) -> usize {
        self.tokens.len()
    }

    fn get(
        &self,
        token: usize,
        attribute: crate::token_match::TokenAttributeIndex,
    ) -> Option<&CompactString> {
        TokenSequence::get(self.tokens, token, attribute)
    }

    fn value_key(&self, token: usize, key: &AttributeKey) -> Option<AttributeValueRef<'_>> {
        let ordinal = self.projection.ordinal_for_key(key)?;
        self.tokens.token(token)?.value(ordinal)
    }

    #[inline(always)]
    fn value_locator(
        &self,
        token: usize,
        locator: &AttributeLocator,
    ) -> Option<AttributeValueRef<'_>> {
        let ordinal = locator.ordinal()?;
        self.tokens.token(token)?.value(ordinal)
    }

    fn get_key(&self, token: usize, key: &AttributeKey) -> Option<&CompactString> {
        match self.value_key(token, key)? {
            AttributeValueRef::Scalar(value) => {
                let ordinal = self.projection.ordinal_for_key(key)?;
                self.tokens.token(token)?.get(ordinal)?;
                // Typed scalar storage returns `&str`, so no `&CompactString`
                // is lent here; callers read scalars through `value_key`.
                let _ = value;
                None
            }
            AttributeValueRef::StringSet(_) => None,
        }
    }
}
