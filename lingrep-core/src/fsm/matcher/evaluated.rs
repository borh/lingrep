use super::assertion::AssertionLookup;
use super::predicate::PredicateSession;
use super::program::{Program, ProgramMatch};
use super::resource::{MatchBudget, MatchResourceError, OutputBudget, compact_heap_bytes};
use crate::corpus::conllu::EnhancedGraph;
use crate::fsm::Match;
use crate::token_match::TokenSequence;

/// A definition the dense machine cannot recognize, recognized instead by the
/// tree evaluator.
///
/// Named for how it runs rather than for `same_as`, the construct that selects
/// it. Span equality compares two spans, which
/// a set-based simulation carrying no per-thread state cannot do. What selects
/// this plan is a property of the definition, not the name of a feature, so a
/// second construct needing the same treatment joins it here rather than
/// arriving as a parallel plan kind.
///
/// Distinct from [`CapturePlan`], which is not an alternative recognizer at all:
/// there the dense machine accepts the span and the program replays it to
/// recover bindings. Here the program *is* the recognizer, so the definition is
/// routed around the recognition NFA in `compiler::nfa` and contributes no
/// states to it.
///
/// [`CapturePlan`]: super::capture::CapturePlan
#[derive(Clone)]
pub(crate) struct EvaluatedPlan(pub(crate) Program);

impl EvaluatedPlan {
    pub(crate) fn try_find_matches<S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        assertions: &mut A,
        graph: Option<&EnhancedGraph>,
    ) -> Result<Vec<Match>, MatchResourceError> {
        let matches = self
            .0
            .matches(budget, predicates, tokens, assertions, graph)?;
        self.to_matches(budget.output, matches)
    }

    fn to_matches(
        &self,
        output: &OutputBudget<'_>,
        matches: Vec<ProgramMatch>,
    ) -> Result<Vec<Match>, MatchResourceError> {
        output.reserve_buffer::<Match>(matches.len())?;
        let mut result = Vec::with_capacity(matches.len());
        for matched in matches {
            output.reserve(compact_heap_bytes(&self.0.definition().name))?;
            result.push(Match {
                pattern: self.0.definition().name.clone(),
                start: matched.start,
                end: matched.end,
                captures: matched.captures,
                witnesses: matched.witnesses,
                graph_bindings: matched.graph_bindings,
                interpretations: matched.interpretations,
                lexical: None,
            });
        }
        Ok(result)
    }
}
