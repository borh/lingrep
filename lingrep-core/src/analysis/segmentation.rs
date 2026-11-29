use crate::utils::sentence_boundaries;

use super::{AnalysisError, SourceRange, TextUnit};

/// Versioned native Japanese sentence-boundary policy.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum JapaneseSegmentationPolicy {
    V1,
}

impl JapaneseSegmentationPolicy {
    #[must_use]
    pub fn sentence_count(self, unit: &TextUnit) -> usize {
        sentence_boundaries(unit.text()).count()
    }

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
