use super::assertion::AssertionLookup;
use super::predicate::PredicateSession;
use super::program::Program;
use super::resource::{MatchBudget, MatchResourceError};
use crate::fsm::Match;
use crate::token_match::TokenSequence;

#[derive(Clone)]
pub(crate) struct CapturePlan(pub(crate) Program);

impl CapturePlan {
    /// Fills `matched`'s captures, and interpretations for an interpreted
    /// definition, whose captures are recovered without consulting
    /// `assertions`.
    pub(crate) fn extract<S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        matched: &mut Match,
        assertions: &mut A,
    ) -> Result<(), MatchResourceError> {
        if let Some(recipe) = &self.0.definition().interpretation {
            (matched.captures, matched.interpretations) = self.0.interpreted_captures(
                recipe,
                budget,
                predicates,
                tokens,
                matched.start..matched.end,
            )?;
        } else {
            matched.captures = self
                .0
                .extract(
                    budget.output,
                    predicates,
                    tokens,
                    matched.start,
                    matched.end,
                    assertions,
                )?
                .expect("NFA-accepted capture span must have a prioritized extraction");
        }
        Ok(())
    }
}
