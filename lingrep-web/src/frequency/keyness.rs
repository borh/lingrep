//! Ranks count-table entries by G² between two document scopes for Compare.
//! [`crate::section_contrast`] orders streamed section columns by signed rate difference.

use std::collections::BTreeMap;

use lingrep_core::execution::CancellationFlag;
use lingrep_corpus::{Direction, ScopeRelation};
use serde::Serialize;

use crate::ling_invocation::LingInvocation;

use super::{
    Condition, Dimension, DocumentScope, FrequencyPair, MAX_PAGE_ROWS, MAX_QUERY_ITEMS, PAGE_ROWS,
    ProjectionBudget, QueryError, Unsupported, group_text, group_value,
};

/// One scope from the request: structured conditions, or a text clause in their
/// place.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub conditions: BTreeMap<String, Condition>,
    pub clause: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ContrastQuery {
    pub pattern: String,
    /// The `--where` scope, then the `--versus` scope.
    pub scopes: [Scope; 2],
    pub offset: usize,
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScopeAnswer {
    /// The clause used to resolve the scope, or empty when every document is admitted.
    pub clause: String,
    pub documents: u64,
    pub tokens: u64,
    /// The pattern's occurrences in the scope and the documents holding them.
    pub occurrences: u64,
    pub works: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Shared {
    pub documents: u64,
    pub tokens: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Side {
    pub count: u64,
    pub works: u64,
    pub per_million: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct SharedCount {
    pub count: u64,
    pub works: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ContrastRow {
    pub rank: u64,
    pub group: serde_json::Value,
    pub text: String,
    #[serde(rename = "where")]
    pub where_side: Side,
    pub versus: Side,
    pub shared: SharedCount,
    pub g2: Option<f64>,
    pub min_expected: Option<f64>,
    pub log2_ratio: Option<f64>,
    /// `where`, `versus` or `equal`; `null` with `g2`.
    pub direction: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ContrastAnswer {
    pub command: String,
    pub recompute_command: String,
    #[serde(rename = "where")]
    pub where_scope: ScopeAnswer,
    pub versus: ScopeAnswer,
    pub shared: Shared,
    /// `disjoint`, `overlapping` or `identical`.
    pub relation: &'static str,
    /// Entries with an occurrence in either scope.
    pub entries: u64,
    pub rows: Vec<ContrastRow>,
}

/// A scope whose conditions or clause a count table cannot answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScopeUnsupported {
    /// `where` or `versus`.
    pub scope: &'static str,
    #[serde(flatten)]
    pub unsupported: Unsupported,
}

const SCOPE_NAMES: [&str; 2] = ["where", "versus"];

impl FrequencyPair {
    pub(super) fn contrast_commands(
        &self,
        clauses: &[String; 2],
        pattern: &str,
    ) -> (String, String) {
        let options = [
            ("--where", clauses[0].as_str()),
            ("--versus", clauses[1].as_str()),
        ];
        (
            self.ling_command(LingInvocation::new(["contrast", "--table"]), &options),
            self.recompute_command(
                LingInvocation::new(["contrast"]),
                &[options[0], options[1], ("--select", pattern)],
            ),
        )
    }

    /// Ranks `query.pattern`'s entries between the two scopes over
    /// `dimensions`, the dimensions of this pair's corpus, and returns the
    /// page of the ranking at `query.offset`.
    ///
    /// # Errors
    ///
    /// An unknown pattern, a table that fails to read, a query above the
    /// resource limits, or a raised `cancellation`. An offset at or past the
    /// last entry is an empty page, not an error.
    pub fn contrast(
        &self,
        dimensions: &[Dimension],
        query: &ContrastQuery,
        cancellation: &CancellationFlag,
    ) -> Result<Result<ContrastAnswer, ScopeUnsupported>, QueryError> {
        let pattern = self.pattern_index(&query.pattern)?;
        let past_end = query.offset >= self.table.pattern_range(pattern)?.len();
        let mut clauses = [String::new(), String::new()];
        let mut resolved = [None, None];
        for (index, scope) in query.scopes.iter().enumerate() {
            let unsupported = |unsupported| ScopeUnsupported {
                scope: SCOPE_NAMES[index],
                unsupported,
            };
            let scope = match DocumentScope::resolve(
                dimensions,
                &scope.conditions,
                scope.clause.as_deref(),
            ) {
                Ok(scope) => scope,
                Err(error) => return Ok(Err(unsupported(error))),
            };
            clauses[index] = scope.source().to_owned();
            resolved[index] = scope.parsed;
        }
        self.admit_query()?;
        let masks = [
            self.admission_mask(resolved[0].as_ref(), cancellation)?,
            self.admission_mask(resolved[1].as_ref(), cancellation)?,
        ];
        let scopes = self.table.scopes([&masks[0], &masks[1]])?;
        let limit = if query.limit == 0 {
            PAGE_ROWS
        } else {
            query.limit.min(MAX_PAGE_ROWS)
        };
        let (entries, page) = if !past_end && query.offset > MAX_QUERY_ITEMS {
            // Skip deep offsets in the spillable ranking instead of keeping
            // every preceding row in the top-N heap.
            let mut ranked = self.table.ranked_contrast_rows(
                pattern,
                &scopes,
                super::SPILL_POLICY,
                std::sync::Arc::new(super::TempBudget::new(super::MAX_TEMP_BYTES)),
                cancellation,
            )?;
            for row in ranked.by_ref().take(query.offset) {
                row?;
            }
            (
                ranked.entries,
                ranked.take(limit).collect::<Result<Vec<_>, _>>()?,
            )
        } else {
            let kept = if past_end { 0 } else { query.offset + limit };
            let ranked = self
                .table
                .contrast_top(pattern, &scopes, kept, cancellation)?;
            (
                ranked.entries,
                ranked.rows.into_iter().skip(query.offset).collect(),
            )
        };
        let mut projection = ProjectionBudget::default();
        let rows = page
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let index = query.offset + index;
                let group = self.table.bounded_group(row.entry, MAX_QUERY_ITEMS)?;
                projection.group(&group)?;
                let side = |scope: usize| Side {
                    count: row.scopes[scope].count,
                    works: row.scopes[scope].works,
                    per_million: row.contrast.rates_per_million[scope],
                };
                Ok(ContrastRow {
                    rank: index as u64 + 1,
                    group: group_value(&group),
                    text: group_text(&group),
                    where_side: side(0),
                    versus: side(1),
                    shared: SharedCount {
                        count: row.shared.count,
                        works: row.shared.works,
                    },
                    g2: row.contrast.log_likelihood,
                    min_expected: row.contrast.min_expected,
                    log2_ratio: row.contrast.log2_ratio,
                    direction: row.contrast.direction.map(|direction| match direction {
                        Direction::First => "where",
                        Direction::Second => "versus",
                        Direction::Equal => "equal",
                    }),
                })
            })
            .collect::<Result<Vec<_>, QueryError>>()?;
        let mut answers = Vec::with_capacity(2);
        for (index, mask) in masks.iter().enumerate() {
            let total = self.table.pattern_total(pattern, mask, cancellation)?;
            answers.push(ScopeAnswer {
                clause: clauses[index].clone(),
                documents: scopes.admission()[index].documents_admitted,
                tokens: scopes.admission()[index].tokens_admitted,
                occurrences: total.occurrences,
                works: total.works,
            });
        }
        let versus = answers.pop().expect("two scopes");
        let where_scope = answers.pop().expect("two scopes");
        let (command, recompute_command) = self.contrast_commands(&clauses, &query.pattern);
        Ok(Ok(ContrastAnswer {
            command,
            recompute_command,
            where_scope,
            versus,
            shared: Shared {
                documents: scopes.shared().documents_admitted,
                tokens: scopes.shared().tokens_admitted,
            },
            relation: match scopes.relation() {
                ScopeRelation::Disjoint => "disjoint",
                ScopeRelation::Overlapping => "overlapping",
                ScopeRelation::Identical => "identical",
            },
            entries,
            rows,
        }))
    }
}
