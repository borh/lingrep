use std::ops::Range;

use lingrep_core::fsm::policy_program::Overlaps;
use serde::{Deserialize, Serialize};

use crate::corpus_runtime::CorpusIdentity;
use crate::revision::RevisionId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PatternKey(u32);

impl PatternKey {
    pub fn new(index: usize) -> Option<Self> {
        u32::try_from(index).ok().map(Self)
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PatternMetadataValue {
    String(String),
    Number(String),
    Bool(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompoundCategory {
    Compound,
    SourceCategories,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum CompoundLength {
    #[serde(rename = "2")]
    Pairs,
    #[serde(rename = "3")]
    ThroughThree,
    #[default]
    #[serde(rename = "all")]
    All,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Compounds {
    #[default]
    Off,
    Derive(CompoundCategory, CompoundLength),
}

impl Compounds {
    pub fn derived(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub(crate) fn max_length(self) -> usize {
        match self {
            Self::Off => 0,
            Self::Derive(_, CompoundLength::Pairs) => 2,
            Self::Derive(_, CompoundLength::ThroughThree) => 3,
            Self::Derive(_, CompoundLength::All) => usize::MAX,
        }
    }
}

/// Options applied to a workbench run on top of its catalog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunOptions {
    pub policy_drops: bool,
    pub compounds: Compounds,
    /// Count, per pattern, the documents it occurs in.
    pub document_reach: bool,
    pub overlaps: Overlaps,
}

/// The `--overlaps` value, and the `o` link key, for `overlaps`; `None` for
/// [`Overlaps::Catalog`], which both omit.
pub fn overlaps_value(overlaps: Overlaps) -> Option<&'static str> {
    match overlaps {
        Overlaps::Catalog => None,
        Overlaps::Keep => Some("keep"),
        Overlaps::Longest => Some("longest"),
    }
}

/// Missing or unrecognized values select [`Overlaps::Catalog`].
pub fn overlaps_of_form(value: Option<&str>) -> Overlaps {
    [Overlaps::Keep, Overlaps::Longest]
        .into_iter()
        .find(|&overlaps| overlaps_value(overlaps) == value)
        .unwrap_or_default()
}

/// Where a published pattern came from. A compound is identified by its
/// ordered component keys; its `複合項目〔A ＋ B〕` name is a label.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PatternOrigin {
    /// A definition declared by the run's catalog.
    Authored {
        /// Occurrences that are a component of at least one chain. Zero
        /// unless the run derived compounds.
        chained_total: u64,
    },
    /// One contiguous chain of two or more adjacent base matches, in order.
    /// Components are authored patterns, never another compound.
    Compound {
        components: Box<[PatternKey]>,
        /// Per authored pattern, this compound's occurrences whose span is
        /// identical to one of that pattern's published matches in the same
        /// sentence; descending by count, then by key.
        coincident: Box<[(PatternKey, u64)]>,
        adjacency: Option<crate::derived_patterns::AdjacencyCounts>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PatternDescriptor {
    pub key: PatternKey,
    pub name: String,
    pub exact_total: u64,
    pub metadata: Box<[(String, PatternMetadataValue)]>,
    pub metadata_conflicts: Box<[String]>,
    pub origin: PatternOrigin,
}

#[cfg(test)]
pub(crate) fn authored(index: usize, name: &str, exact_total: u64) -> PatternDescriptor {
    PatternDescriptor {
        key: PatternKey::new(index).unwrap(),
        name: name.into(),
        exact_total,
        metadata_conflicts: Box::default(),
        metadata: Box::default(),
        origin: PatternOrigin::Authored { chained_total: 0 },
    }
}

#[cfg(test)]
pub(crate) fn test_catalog(names: &[&str]) -> Vec<PatternDescriptor> {
    names
        .iter()
        .enumerate()
        .map(|(i, name)| authored(i, name, 0))
        .collect()
}

impl PatternDescriptor {
    /// The ordered component keys of a compound; `None` for an authored
    /// pattern.
    pub fn components(&self) -> Option<&[PatternKey]> {
        match &self.origin {
            PatternOrigin::Authored { .. } => None,
            PatternOrigin::Compound { components, .. } => Some(components),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CaptureKey(u32);

impl CaptureKey {
    pub fn new(index: usize) -> Option<Self> {
        u32::try_from(index).ok().map(Self)
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CaptureDescriptor {
    pub key: CaptureKey,
    pub pattern_key: PatternKey,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureSpanRef {
    pub capture_key: CaptureKey,
    pub span: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchRef {
    #[serde(default)]
    pub basic_dependency: Option<Box<lingrep_core::fsm::BasicDependency>>,
    pub sentence_index: u64,
    pub span: Range<usize>,
    pub pattern_key: PatternKey,
    pub captures: Box<[CaptureSpanRef]>,
    #[serde(with = "crate::result_index::bindings")]
    pub graph_bindings: Box<[lingrep_core::fsm::GraphBinding]>,
    #[serde(default)]
    pub interpretations: Box<[lingrep_core::fsm::Interpretation]>,
    pub lexical: Option<LexicalMatchRef>,
    /// Whether this match is a component of a derived chain. `false` for a
    /// compound's own match and whenever the run derived no compounds.
    pub in_chain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LexicalMatchRef {
    pub term: String,
    pub matched_by: Box<[String]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedSnapshot {
    pub policy_drops: Option<lingrep_core::fsm::PolicyDropReport>,
    pub definition_coverage: Option<lingrep_core::fsm::DefinitionCoverage>,
    pub named_groups: std::collections::BTreeMap<String, Vec<PatternKey>>,
    pub search_scope: crate::search_scope::SearchScope,
    pub excluded_sentences: u64,
    /// Sentences admitted by `search_scope` in this run's artifact.
    pub admission: lingrep_core::execution::SentenceAdmission,
    /// CLI arguments for the catalog, scope and overlaps; excludes the compound
    /// rows of the Analysis tools page.
    pub cli_arguments: String,
    pub revision: RevisionId,
    pub corpus_identity: CorpusIdentity,
    pub source: std::sync::Arc<str>,
    pub run_options: RunOptions,
    pub patterns: Box<[PatternDescriptor]>,
    pub match_refs: Box<[MatchRef]>,
    pub result_index: Option<std::sync::Arc<crate::result_index::ResultIndex>>,
    pub capture_catalog: Box<[CaptureDescriptor]>,
    /// Exact per-`(pattern, section)` sentence counts, or the reason section
    /// counts are unavailable.
    pub sections: crate::section_tally::SectionAvailability,
    /// Sentences observed by the sink. Checked against
    /// `ExecutionProgress::sentences_admitted` before publication; see
    /// `resolve_scan`.
    pub observed_sentences: u64,
    /// Observed sentences with at least one published match, counted once per
    /// sentence.
    pub matched_sentences: u64,
    pub documents: Option<DocumentSummary>,
    /// Sentences omitted as oversized (`TokenizedAdmission::Omit`), when any.
    /// A completed run carrying omissions is published with a warning banner.
    pub oversized_omissions: Option<lingrep_core::execution::OversizedSentenceOmissions>,
    /// Attributes referenced by the catalog that the corpus's token schema does
    /// not carry, when any. Positive tests over them matched nothing.
    pub unavailable_attributes: Option<UnavailableAttributes>,
    /// The vector table used to resolve the catalog's `near` tests.
    pub vectors_binding: Option<crate::patterns::BoundWordVectors>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnavailableAttributes {
    pub keys: Box<[lingrep_core::token_match::AttributeKey]>,
    pub schema: Box<str>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DocumentReach {
    /// Distinct documents with at least one occurrence.
    pub documents: u64,
    /// Documents with 1, 2–4, 5–9 and 10 or more matches, respectively.
    pub distribution: [u64; 4],
    /// The largest per-document occurrence counts, descending, at most five.
    pub top_counts: Box<[u64]>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DocumentSummary {
    /// Documents with at least one scanned sentence.
    pub documents_scanned: u64,
    pub by_pattern: Box<[DocumentReach]>,
}

impl DocumentSummary {
    pub fn reach(&self, key: PatternKey) -> Option<&DocumentReach> {
        self.by_pattern.get(key.index())
    }
}

impl CompletedSnapshot {
    pub fn pattern(&self, key: PatternKey) -> Option<&PatternDescriptor> {
        self.patterns
            .get(key.index())
            .filter(|descriptor| descriptor.key == key)
    }

    pub fn match_ref(&self, key: PatternKey, ordinal: usize) -> Option<&MatchRef> {
        self.match_refs
            .iter()
            .filter(|reference| reference.pattern_key == key)
            .nth(ordinal)
    }

    pub fn capture(&self, key: CaptureKey) -> Option<&CaptureDescriptor> {
        self.capture_catalog
            .get(key.index())
            .filter(|descriptor| descriptor.key == key)
    }
}
