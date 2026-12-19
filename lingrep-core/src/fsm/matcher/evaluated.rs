use super::assertion::AssertionLookup;
use super::predicate::PredicateSession;
use super::program::{EvaluatedSentence, Program, ProgramMatch};
use super::resource::{MatchBudget, MatchResourceError, OutputBudget, compact_heap_bytes};
use crate::fsm::Match;
use crate::token_match::TokenSequence;

/// Recognizer for definitions that require the tree evaluator rather than the
/// dense NFA (such as `same_as` span equality). These definitions are excluded
/// from the recognition NFA in `compiler::nfa`.
#[derive(Clone)]
pub(crate) struct EvaluatedPlan(pub(crate) Program);

impl EvaluatedPlan {
    pub(super) fn try_find_matches<S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        sentence: &mut EvaluatedSentence<'_, S>,
        assertions: &mut A,
    ) -> Result<Vec<Match>, MatchResourceError> {
        let matches = self.0.matches(budget, predicates, sentence, assertions)?;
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
