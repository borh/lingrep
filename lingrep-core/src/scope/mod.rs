//! Parser and evaluator for `--where` scope clauses.
//!
//! Evaluation is tri-state: a predicate over a missing field or an incompatible
//! value shape evaluates false in both polarities, so a clause and its
//! complement are not exhaustive.

mod eval;
mod labels;
mod lex;
mod parse;
mod tally;

use std::collections::BTreeSet;
use std::ops::Range;

use parse::Clause;

pub use eval::{DocumentOutcome, ExclusionReason, Verdict};
pub use labels::{ActiveLabels, NoLabels};
pub use lex::document_selector;
pub use tally::{ScopeOverflow, ScopeUniverse};

/// A parsed, immutable scope clause.
#[derive(Clone, Debug)]
pub struct ScopeClause {
    root: Clause,
    source: String,
    division_kinds: BTreeSet<String>,
}

impl ScopeClause {
    /// Parses a scope clause, returning a [`ScopeError`] with the offending byte range on failure.
    pub fn parse(source: &str) -> Result<Self, ScopeError> {
        let root = parse::parse(source)?;
        let mut division_kinds = BTreeSet::new();
        collect_division_kinds(&root, &mut division_kinds);
        Ok(Self {
            root,
            source: source.to_owned(),
            division_kinds,
        })
    }

    /// Returns the original clause source text.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Returns `true` if any leaf is a `@section` predicate.
    #[must_use]
    pub fn names_sections(&self) -> bool {
        !self.section_labels().is_empty()
    }

    /// Returns every `@section` label referenced by the clause.
    #[must_use]
    pub fn section_labels(&self) -> BTreeSet<&str> {
        let mut labels = BTreeSet::new();
        collect_labels(&self.root, &mut labels);
        labels
    }

    /// Returns every `@document.*` and `@sentence.*` metadata key referenced outside `within(...)` predicates.
    #[must_use]
    pub fn metadata_keys(&self) -> BTreeSet<&str> {
        let mut keys = BTreeSet::new();
        collect_metadata_keys(&self.root, &mut keys);
        keys
    }

    /// Returns `true` if the clause references `@sentence.*` fields or `within(...)` divisions.
    #[must_use]
    pub fn requires_sentence_values(&self) -> bool {
        self.names_divisions()
            || self
                .metadata_keys()
                .iter()
                .any(|key| key.starts_with("@sentence."))
    }

    pub fn names_divisions(&self) -> bool {
        !self.division_kinds.is_empty()
    }
    pub fn validate_structure(
        &self,
        context: &crate::corpus::StructuralContext,
    ) -> Result<(), String> {
        for kind in &self.division_kinds {
            if !context.observes(kind) {
                let reason = match context.observations.get(kind) {
                    Some(crate::corpus::DivisionObservation::Unavailable { reason }) => {
                        reason.as_str()
                    }
                    _ => "this source does not observe this division kind",
                };
                return Err(format!(
                    "structural scope `{kind}` is unavailable: {reason}"
                ));
            }
        }
        Ok(())
    }

    pub(crate) const fn root(&self) -> &Clause {
        &self.root
    }
}

/// Error returned when parsing a scope clause fails.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ScopeError {
    pub message: String,
    /// Byte range in the clause source where the error occurred.
    pub byte_range: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Membership {
    In,
    NotIn,
}

#[derive(Clone, Debug)]
pub(crate) enum Predicate {
    Compare(String, Comparison, String),
    Order(String, Comparison, f64),
    Member(String, Membership, Vec<String>),
    /// `(key, negated, member)`
    Contains(String, bool, String),
    /// `@section` predicate; `=` and `!=` are normalized at parse time into single-member `In` and `NotIn`.
    Section(Membership, Vec<String>),
}

fn collect_labels<'a>(clause: &'a Clause, labels: &mut BTreeSet<&'a str>) {
    match clause {
        Clause::Within { .. } => {}
        Clause::All(parts) | Clause::Any(parts) => {
            for part in parts {
                collect_labels(part, labels);
            }
        }
        Clause::Leaf(Predicate::Section(_, members)) => {
            labels.extend(members.iter().map(String::as_str));
        }
        Clause::Leaf(_) => {}
    }
}

fn collect_metadata_keys<'a>(clause: &'a Clause, keys: &mut BTreeSet<&'a str>) {
    match clause {
        Clause::Within { .. } => {}
        Clause::All(parts) | Clause::Any(parts) => {
            for part in parts {
                collect_metadata_keys(part, keys);
            }
        }
        Clause::Leaf(
            Predicate::Compare(key, _, _)
            | Predicate::Order(key, _, _)
            | Predicate::Member(key, _, _)
            | Predicate::Contains(key, _, _),
        ) => {
            keys.insert(key.as_str());
        }
        Clause::Leaf(Predicate::Section(_, _)) => {}
    }
}

fn collect_division_kinds(clause: &Clause, kinds: &mut BTreeSet<String>) {
    match clause {
        Clause::Within { kind, .. } => {
            kinds.insert(kind.clone());
        }
        Clause::All(parts) | Clause::Any(parts) => {
            for part in parts {
                collect_division_kinds(part, kinds);
            }
        }
        Clause::Leaf(_) => {}
    }
}
