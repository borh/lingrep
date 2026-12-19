//! Trait abstracting a sentence's active section labels for scope evaluation.

/// Active section-label membership query for a single sentence.
pub trait ActiveLabels {
    fn contains(&self, label: &str) -> bool;
}

impl ActiveLabels for [String] {
    fn contains(&self, label: &str) -> bool {
        self.iter().any(|active| active == label)
    }
}

/// Empty active-label set for document-only evaluation.
pub struct NoLabels;

impl ActiveLabels for NoLabels {
    fn contains(&self, _label: &str) -> bool {
        false
    }
}
