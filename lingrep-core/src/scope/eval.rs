//! Tri-state scope-clause evaluation over document, sentence, and division metadata.
//!
//! `Unmet` predicates evaluate false in both polarities; evaluation records the
//! first unmet [`ExclusionReason`] in source order independently of boolean folding.

use crate::corpus::{Metadata, MetadataScalar, MetadataValue};

use super::labels::{ActiveLabels, NoLabels};
use super::parse::Clause;
use super::{Comparison, Membership, Predicate, ScopeClause};

/// Reason a document or sentence was excluded by a scope clause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExclusionReason {
    /// All predicates evaluated and the clause returned false.
    Predicate,
    /// A predicate referenced a metadata key or division kind absent from the target.
    MissingField,
    /// A predicate referenced a key whose value type is incompatible with the operator.
    ShapeMismatch,
}

/// Admission outcome for a document or sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The clause evaluated to true.
    Admitted,
    /// The clause evaluated to false or unmet.
    Excluded(ExclusionReason),
}

/// Result of evaluating a clause against document metadata alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentOutcome {
    /// Resolved from document metadata; applies to every sentence in the document.
    Decided(Verdict),
    /// Requires per-sentence metadata, active section labels, or covering divisions.
    RequiresSentences,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Truth {
    True,
    False,
    Unmet(ExclusionReason),
    /// Evaluation requires sentence-level data unavailable in the document pass.
    Indeterminate,
}

impl Truth {
    const fn is_indeterminate(self) -> bool {
        matches!(self, Self::Indeterminate)
    }

    const fn unmet(self) -> Option<ExclusionReason> {
        match self {
            Self::Unmet(reason) => Some(reason),
            Self::True | Self::False | Self::Indeterminate => None,
        }
    }
}

enum Sections<'a, L: ?Sized> {
    Unknown,
    Active(&'a L),
}

enum SentenceValues<'a> {
    Deferred,
    Present(&'a Metadata, &'a crate::corpus::StructuralContext),
    Division,
}

impl ScopeClause {
    /// Evaluates the clause from document metadata alone.
    ///
    /// Returns [`DocumentOutcome::Decided`] when the clause contains no `@section`,
    /// `@sentence.*`, or `within(...)` predicates.
    #[must_use]
    pub fn evaluate_document(&self, metadata: &Metadata) -> DocumentOutcome {
        let mut first_unmet = None;
        let truth = evaluate::<NoLabels>(
            self.root(),
            metadata,
            &Sections::Unknown,
            &SentenceValues::Deferred,
            &mut first_unmet,
        );
        match truth {
            Truth::True => DocumentOutcome::Decided(Verdict::Admitted),
            Truth::False | Truth::Unmet(_) => DocumentOutcome::Decided(Verdict::Excluded(
                first_unmet.unwrap_or(ExclusionReason::Predicate),
            )),
            Truth::Indeterminate => DocumentOutcome::RequiresSentences,
        }
    }

    /// Evaluates the clause for one sentence.
    ///
    /// Metadata predicates read only their explicit owner (`@document.*` or `@sentence.*`).
    /// Each `within(...)` predicate evaluates all of its body conditions against one covering division.
    #[must_use]
    pub fn evaluate_sentence<L: ActiveLabels + ?Sized>(
        &self,
        metadata: &Metadata,
        sentence_metadata: &Metadata,
        labels: &L,
        structure: &crate::corpus::StructuralContext,
    ) -> Verdict {
        let mut first_unmet = None;
        let truth = evaluate::<L>(
            self.root(),
            metadata,
            &Sections::Active(labels),
            &SentenceValues::Present(sentence_metadata, structure),
            &mut first_unmet,
        );
        if matches!(truth, Truth::True) {
            return Verdict::Admitted;
        }
        Verdict::Excluded(first_unmet.unwrap_or(ExclusionReason::Predicate))
    }
}

/// Evaluates all branches in source order without short-circuiting so `first_unmet` is independent of branch order.
fn evaluate<L: ActiveLabels + ?Sized>(
    clause: &Clause,
    metadata: &Metadata,
    sections: &Sections<'_, L>,
    sentence_values: &SentenceValues<'_>,
    first_unmet: &mut Option<ExclusionReason>,
) -> Truth {
    match clause {
        Clause::Within {
            kind,
            body,
            negated,
        } => {
            let context = match sentence_values {
                SentenceValues::Deferred => return Truth::Indeterminate,
                SentenceValues::Present(_, context) => context,
                SentenceValues::Division => return Truth::False,
            };
            let mut result = Truth::False;
            if context.observes(kind) {
                for division in context
                    .divisions
                    .iter()
                    .filter(|division| division.kind == *kind)
                {
                    let mut unmet = None;
                    let value = evaluate::<NoLabels>(
                        body,
                        &division.metadata,
                        &Sections::Unknown,
                        &SentenceValues::Division,
                        &mut unmet,
                    );
                    if value == Truth::True {
                        result = Truth::True;
                        break;
                    }
                    if let Truth::Unmet(reason) = value
                        && result == Truth::False
                    {
                        result = Truth::Unmet(reason);
                    }
                }
            } else {
                result = Truth::Unmet(ExclusionReason::MissingField);
            }
            if *negated {
                result = match result {
                    Truth::True => Truth::False,
                    Truth::False => Truth::True,
                    unknown => unknown,
                };
            }
            if let Truth::Unmet(reason) = result {
                first_unmet.get_or_insert(reason);
            }
            result
        }
        Clause::All(parts) => parts
            .iter()
            .map(|part| evaluate(part, metadata, sections, sentence_values, first_unmet))
            .fold(Truth::True, |accumulated, truth| {
                if accumulated == Truth::False || truth == Truth::False {
                    Truth::False
                } else if let Truth::Unmet(reason) = accumulated {
                    Truth::Unmet(reason)
                } else if let Truth::Unmet(reason) = truth {
                    Truth::Unmet(reason)
                } else if accumulated.is_indeterminate() || truth.is_indeterminate() {
                    Truth::Indeterminate
                } else {
                    Truth::True
                }
            }),
        Clause::Any(parts) => parts
            .iter()
            .map(|part| evaluate(part, metadata, sections, sentence_values, first_unmet))
            .fold(Truth::False, |accumulated, truth| {
                if matches!(accumulated, Truth::True) || matches!(truth, Truth::True) {
                    Truth::True
                } else if accumulated.is_indeterminate() || truth.is_indeterminate() {
                    Truth::Indeterminate
                } else if let Truth::Unmet(reason) = accumulated {
                    Truth::Unmet(reason)
                } else if let Truth::Unmet(reason) = truth {
                    Truth::Unmet(reason)
                } else {
                    Truth::False
                }
            }),
        Clause::Leaf(Predicate::Section(membership, members)) => match sections {
            Sections::Unknown => Truth::Indeterminate,
            Sections::Active(labels) => {
                let present = members.iter().any(|member| labels.contains(member));
                truth(matches!(membership, Membership::In) == present)
            }
        },
        Clause::Leaf(predicate) => {
            let truth = judge(predicate, metadata, sentence_values);
            if let Some(reason) = truth.unmet() {
                first_unmet.get_or_insert(reason);
            }
            truth
        }
    }
}

fn judge(
    predicate: &Predicate,
    metadata: &Metadata,
    sentence_values: &SentenceValues<'_>,
) -> Truth {
    let key = match predicate {
        Predicate::Compare(key, _, _)
        | Predicate::Order(key, _, _)
        | Predicate::Member(key, _, _)
        | Predicate::Contains(key, _, _) => key,
        // Unreachable: `evaluate` handles `Predicate::Section` before calling `judge`.
        Predicate::Section(_, _) => return Truth::False,
    };
    let value = match sentence_values {
        SentenceValues::Division => lookup(metadata, key),
        SentenceValues::Deferred if key.starts_with("@sentence.") => {
            return Truth::Indeterminate;
        }
        SentenceValues::Deferred => key
            .strip_prefix("@document.")
            .and_then(|key| lookup(metadata, key)),
        SentenceValues::Present(sentence_metadata, _) => {
            if let Some(key) = key.strip_prefix("@sentence.") {
                lookup(sentence_metadata, key)
            } else {
                key.strip_prefix("@document.")
                    .and_then(|key| lookup(metadata, key))
            }
        }
    };
    let Some(value) = value else {
        return Truth::Unmet(ExclusionReason::MissingField);
    };
    match predicate {
        Predicate::Compare(_, comparison, literal) => {
            scalar(value).map_or(Truth::Unmet(ExclusionReason::ShapeMismatch), |scalar| {
                let equal = scalar.comparison_text() == *literal;
                truth(matches!(comparison, Comparison::Equal) == equal)
            })
        }
        Predicate::Order(_, comparison, literal) => scalar(value).and_then(decimal).map_or(
            Truth::Unmet(ExclusionReason::ShapeMismatch),
            |actual| match comparison {
                Comparison::Less => truth(actual < *literal),
                Comparison::LessEqual => truth(actual <= *literal),
                Comparison::Greater => truth(actual > *literal),
                Comparison::GreaterEqual => truth(actual >= *literal),
                // Unreachable: the parser constructs `Order` only for `<`, `<=`, `>`, and `>=`.
                Comparison::Equal | Comparison::NotEqual => Truth::False,
            },
        ),
        Predicate::Member(_, membership, members) => {
            scalar(value).map_or(Truth::Unmet(ExclusionReason::ShapeMismatch), |scalar| {
                let present = members
                    .iter()
                    .any(|member| scalar.comparison_text() == *member);
                truth(matches!(membership, Membership::In) == present)
            })
        }
        Predicate::Contains(_, negated, member) => match value {
            MetadataValue::Scalars(list) => {
                let present = list
                    .iter()
                    .any(|scalar| scalar.comparison_text() == *member);
                truth(*negated != present)
            }
            MetadataValue::Scalar(_) | MetadataValue::Opaque(_) => {
                Truth::Unmet(ExclusionReason::ShapeMismatch)
            }
        },
        // Unreachable: the key-extraction match above returns first.
        Predicate::Section(_, _) => Truth::False,
    }
}

const fn truth(holds: bool) -> Truth {
    if holds { Truth::True } else { Truth::False }
}

fn lookup<'a>(metadata: &'a Metadata, key: &str) -> Option<&'a MetadataValue> {
    metadata
        .iter()
        .find(|(candidate, _)| candidate == key)
        .map(|(_, value)| value)
}

const fn scalar(value: &MetadataValue) -> Option<&MetadataScalar> {
    match value {
        MetadataValue::Scalar(scalar) => Some(scalar),
        MetadataValue::Scalars(_) | MetadataValue::Opaque(_) => None,
    }
}

/// Parses both string and numeric scalars as `f64` because corpus metadata may store numbers as strings.
fn decimal(scalar: &MetadataScalar) -> Option<f64> {
    match scalar {
        MetadataScalar::String(text) | MetadataScalar::Number(text) => text.parse().ok(),
        MetadataScalar::Bool(_) => None,
    }
}
