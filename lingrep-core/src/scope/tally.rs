use serde::{Deserialize, Serialize};

use super::{ExclusionReason, Verdict};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopeOverflow;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct ScopeUniverse {
    pub admitted: u64,
    pub excluded_by_predicate: u64,
    pub excluded_missing_field: u64,
    pub excluded_shape_mismatch: u64,
}

impl ScopeUniverse {
    pub fn record(&mut self, verdict: Verdict, weight: u64) -> Result<(), ScopeOverflow> {
        let bucket = match verdict {
            Verdict::Admitted => &mut self.admitted,
            Verdict::Excluded(ExclusionReason::Predicate) => &mut self.excluded_by_predicate,
            Verdict::Excluded(ExclusionReason::MissingField) => &mut self.excluded_missing_field,
            Verdict::Excluded(ExclusionReason::ShapeMismatch) => &mut self.excluded_shape_mismatch,
        };
        *bucket = bucket.checked_add(weight).ok_or(ScopeOverflow)?;
        Ok(())
    }

    pub fn total(&self) -> Result<u64, ScopeOverflow> {
        self.admitted
            .checked_add(self.excluded_by_predicate)
            .and_then(|sum| sum.checked_add(self.excluded_missing_field))
            .and_then(|sum| sum.checked_add(self.excluded_shape_mismatch))
            .ok_or(ScopeOverflow)
    }
}
