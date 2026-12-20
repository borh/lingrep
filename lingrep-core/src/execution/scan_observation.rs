//! Records which catalog-named annotation keys and relation labels a scan found in the corpus.

use crate::fsm::{BoundCatalog, RelationLabelReference};
use crate::token_match::{AttributeKey, AttributeValueRef, TokenSequence};

/// What a scan found of the corpus values a bound catalog names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanObservations {
    /// Each referenced CoNLL-U annotation key that is read from FEATS or MISC
    /// on demand, with whether any scanned word carried a value for it.
    /// Empty when no sentence was observed.
    pub annotation_keys: Vec<(AttributeKey, bool)>,
    /// Whether any scanned edge matched each term, indexed like
    /// [`CompiledCatalog::relation_label_references`](crate::fsm::CompiledCatalog::relation_label_references),
    /// or empty when no sentence was observed.
    pub relation_labels: Vec<bool>,
    /// Whether any scanned sentence carried an enhanced dependency edge.
    pub enhanced_edges: bool,
}

impl ScanObservations {
    pub(crate) fn merge(&mut self, other: Self) {
        self.enhanced_edges |= other.enhanced_edges;
        if self.annotation_keys.is_empty() {
            self.annotation_keys = other.annotation_keys;
        } else {
            for (slot, (_, observed)) in self.annotation_keys.iter_mut().zip(other.annotation_keys)
            {
                slot.1 |= observed;
            }
        }
        if self.relation_labels.is_empty() {
            self.relation_labels = other.relation_labels;
        } else {
            for (slot, observed) in self.relation_labels.iter_mut().zip(other.relation_labels) {
                *slot |= observed;
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ScanProbe {
    annotation_keys: Box<[AttributeKey]>,
    relation_labels: Box<[RelationLabelReference]>,
    relation_key: Option<AttributeKey>,
}

impl ScanProbe {
    pub(crate) fn new(catalog: &BoundCatalog) -> Self {
        Self {
            annotation_keys: catalog.projection().on_demand_keys().cloned().collect(),
            relation_labels: catalog.compiled.relation_label_references().into(),
            relation_key: AttributeKey::new("dep.rel").ok(),
        }
    }

    pub(crate) fn observe(&self, sentence: &dyn TokenSequence, into: &mut ScanObservations) {
        if !self.annotation_keys.is_empty() {
            if into.annotation_keys.is_empty() {
                into.annotation_keys = self
                    .annotation_keys
                    .iter()
                    .map(|key| (key.clone(), false))
                    .collect();
            }
            for (key, observed) in &mut into.annotation_keys {
                if !*observed {
                    *observed =
                        (0..sentence.len()).any(|token| match sentence.value_key(token, key) {
                            Some(AttributeValueRef::Scalar(_)) => true,
                            Some(AttributeValueRef::StringSet(values)) => !values.is_empty(),
                            None => false,
                        });
                }
            }
        }
        if self.relation_labels.is_empty() {
            return;
        }
        into.relation_labels
            .resize(self.relation_labels.len(), false);
        if self.pending(false, &into.relation_labels)
            && let Some(key) = &self.relation_key
        {
            for token in 0..sentence.len() {
                if let Some(label) = sentence.scalar_key(token, key) {
                    self.mark(false, label, &mut into.relation_labels);
                }
            }
        }
        if self.pending(true, &into.relation_labels) {
            for edge in sentence.enhanced_edges() {
                into.enhanced_edges = true;
                self.mark(true, edge.relation(), &mut into.relation_labels);
            }
        }
    }

    fn pending(&self, enhanced: bool, observed: &[bool]) -> bool {
        self.relation_labels
            .iter()
            .zip(observed)
            .any(|(term, observed)| !observed && term.is_enhanced() == enhanced)
    }

    fn mark(&self, enhanced: bool, label: &str, observed: &mut [bool]) {
        for (term, observed) in self.relation_labels.iter().zip(observed) {
            if !*observed && term.is_enhanced() == enhanced {
                *observed = term.matches(label);
            }
        }
    }
}
