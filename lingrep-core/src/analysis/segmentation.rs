use crate::utils::sentence_boundaries;

use super::{AnalysisError, SourceRange, TextUnit};

/// Versioned native Japanese sentence-boundary policy.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum JapaneseSegmentationPolicy {
    V1,
}

impl JapaneseSegmentationPolicy {
    /// Returns ordered UTF-8 byte ranges without copying admitted text.
    pub fn sentence_ranges(self, unit: &TextUnit) -> Result<Box<[SourceRange]>, AnalysisError> {
        sentence_boundaries(unit.text())
            .map(|sentence| {
                unit.source_range(sentence.start, sentence.end)
                    .map_err(|_| AnalysisError::InvalidSourceRange)
            })
            .collect()
    }
}
