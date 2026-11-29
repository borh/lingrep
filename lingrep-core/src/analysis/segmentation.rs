use crate::utils::{for_each_sentence, sentence_boundaries};

use super::{AnalysisError, SourceRange, TextUnit};

/// Versioned native Japanese sentence-boundary policy.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum JapaneseSegmentationPolicy {
    V2,
}

impl JapaneseSegmentationPolicy {
    pub(super) const BOUNDARY_POLICY: &str = "ja-segmenter-split-quotes-v1";

    #[must_use]
    pub fn sentence_count(self, unit: &TextUnit) -> usize {
        let mut count = 0;
        for_each_sentence(unit.text(), |_| count += 1);
        count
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
