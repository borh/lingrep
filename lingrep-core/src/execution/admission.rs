//! Pre-resolved document or sentence admission sets for bounded execution runs.

use roaring::RoaringTreemap;

use crate::execution::SentenceLocation;

/// Pre-resolved set of documents or corpus sentence ordinals admitted to matching.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum SentenceAdmission {
    /// Admits every sentence.
    #[default]
    All,
    /// Admits sentences whose [`SentenceLocation::document_id`] is in the set.
    Documents(RoaringTreemap),
    /// Admits sentences whose [`SentenceLocation::corpus_sentence_ordinal`] is in the set.
    ///
    /// Valid only for sources with stable artifact ordinals (not direct streaming sources
    /// that compact ordinals while reading).
    Sentences(RoaringTreemap),
}

impl Eq for SentenceAdmission {}

impl SentenceAdmission {
    /// Returns `true` if `location` is admitted by this filter.
    #[must_use]
    pub fn admits(&self, location: &SentenceLocation) -> bool {
        match self {
            Self::All => true,
            Self::Documents(documents) => documents.contains(location.document_id.get()),
            Self::Sentences(sentences) => sentences.contains(location.corpus_sentence_ordinal),
        }
    }

    /// Returns `true` for [`Self::All`], allowing callers to skip per-sentence admission checks.
    #[must_use]
    pub const fn is_unrestricted(&self) -> bool {
        matches!(self, Self::All)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::corpus::DocumentId;

    fn location() -> SentenceLocation {
        SentenceLocation {
            lookaround_divisions: None,
            source_metadata: None,
            corpus_sentence_ordinal: 3,
            document_id: DocumentId::new(7),
            document_ordinal: 11,
            document_sentence_ordinal: 1,
            source_name: Arc::from("test"),
        }
    }

    #[test]
    fn all_admits_everything() {
        assert!(SentenceAdmission::All.admits(&location()));
        assert!(SentenceAdmission::All.is_unrestricted());
    }

    #[test]
    fn documents_reads_the_document_id() {
        let admission = SentenceAdmission::Documents(RoaringTreemap::from_iter([7_u64]));
        assert!(admission.admits(&location()));
        assert!(!admission.is_unrestricted());
        for wrong in [3_u64, 1, 11] {
            assert!(
                !SentenceAdmission::Documents(RoaringTreemap::from_iter([wrong]))
                    .admits(&location()),
                "document admission matched on {wrong}"
            );
        }
    }

    #[test]
    fn sentences_reads_the_corpus_ordinal() {
        let admission = SentenceAdmission::Sentences(RoaringTreemap::from_iter([3_u64]));
        assert!(admission.admits(&location()));
        assert!(!admission.is_unrestricted());
        for wrong in [1_u64, 7, 11] {
            assert!(
                !SentenceAdmission::Sentences(RoaringTreemap::from_iter([wrong]))
                    .admits(&location()),
                "sentence admission matched on {wrong}"
            );
        }
    }
}
