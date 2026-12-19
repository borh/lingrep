//! Per-sentence pairing of raw match candidates with their publication outcomes.

use super::Match;

/// One researcher-visible raw candidate and its result-policy outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplainedMatch {
    /// Canonical match produced by the pattern recognizer.
    pub raw: Match,
    /// Published match after result policy, or `None` when policy suppresses
    /// the candidate. May carry a different span or pattern name than `raw`.
    pub published: Option<Match>,
}

/// Explanation of one sentence's researcher-visible pattern candidates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentenceExplanation {
    /// Candidates in canonical raw-match order, excluding synthesized policy
    /// evidence.
    pub candidates: Box<[ExplainedMatch]>,
}
