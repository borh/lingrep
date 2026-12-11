use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::policy_engine::OperationCounters;
use super::policy_program::{BoundProgram, DefId, DefinitionDomain};

const ROW_LIMIT: usize = 16_384;
const REPORT_BYTES: usize = 4 * 1024 * 1024;

type DropKey = (usize, DefId, DropCause);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DropCounts(Option<BTreeMap<DropKey, u64>>);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum DropCause {
    Witness(DefId),
    Ambiguous,
    Statement,
}

impl DropCounts {
    pub(crate) fn new() -> Self {
        Self(Some(BTreeMap::new()))
    }

    pub(crate) fn record(&mut self, statement: usize, dropped: DefId, cause: DropCause) {
        let Some(rows) = &mut self.0 else { return };
        let key = (statement, dropped, cause);
        if let Some(count) = rows.get_mut(&key) {
            *count += 1;
        } else if rows.len() < ROW_LIMIT {
            rows.insert(key, 1);
        } else {
            self.0 = None;
        }
    }

    pub(crate) fn report(
        &self,
        program: &BoundProgram,
        domain: &DefinitionDomain,
        totals: &[OperationCounters],
    ) -> PolicyDropReport {
        let statements = program
            .labels()
            .iter()
            .zip(totals)
            .enumerate()
            .map(|(index, (label, total))| PolicyDropStatement {
                statement: index + 1,
                text: label.text().to_owned(),
                source: label.source().map(str::to_owned),
                line: (label.line() > 0).then_some(label.line()),
                column: label.column(),
                source_kind: if label.line() == 0 {
                    PolicyStatementSource::OverlapOverride
                } else {
                    PolicyStatementSource::Authored
                },
                dropped: total.dropped,
            })
            .collect();
        let rows = self
            .0
            .as_ref()
            .filter(|rows| {
                rows.keys()
                    .try_fold(0usize, |bytes, &(_, dropped, cause)| {
                        let witness = match cause {
                            DropCause::Witness(witness) => domain.name(witness).len(),
                            _ => 0,
                        };
                        let bytes = bytes.saturating_add(192).saturating_add(
                            domain
                                .name(dropped)
                                .len()
                                .saturating_add(witness)
                                .saturating_mul(6),
                        );
                        (bytes <= REPORT_BYTES).then_some(bytes)
                    })
                    .is_some()
            })
            .map(|rows| {
                rows.iter()
                    .map(|(&(statement, dropped, cause), &count)| PolicyDropRow {
                        statement: statement + 1,
                        dropped_definition: domain.name(dropped).to_owned(),
                        cause: match cause {
                            DropCause::Witness(witness) => PolicyDropCause::ResolveWitness {
                                witness: domain.name(witness).to_owned(),
                            },
                            DropCause::Ambiguous => PolicyDropCause::AmbiguousResolve,
                            DropCause::Statement => PolicyDropCause::Statement,
                        },
                        count,
                    })
                    .collect()
            });
        PolicyDropReport { statements, rows }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PolicyDropReport {
    pub statements: Vec<PolicyDropStatement>,
    /// Absent when the complete attribution table exceeds its budget.
    pub rows: Option<Vec<PolicyDropRow>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PolicyDropStatement {
    pub statement: usize,
    pub text: String,
    pub source: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub source_kind: PolicyStatementSource,
    pub dropped: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PolicyStatementSource {
    Authored,
    OverlapOverride,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PolicyDropRow {
    pub statement: usize,
    pub dropped_definition: String,
    #[serde(flatten)]
    pub cause: PolicyDropCause,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "cause", rename_all = "snake_case")]
pub enum PolicyDropCause {
    ResolveWitness { witness: String },
    AmbiguousResolve,
    Statement,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn distinct_row_limit_rejects_the_table_without_retaining_partial_attribution() {
        let mut counts = DropCounts::new();
        for index in 0..ROW_LIMIT {
            counts.record(0, DefId(index), DropCause::Statement);
        }
        counts.record(0, DefId(0), DropCause::Statement);
        assert_eq!(
            counts
                .0
                .as_ref()
                .unwrap()
                .get(&(0, DefId(0), DropCause::Statement)),
            Some(&2)
        );
        counts.record(0, DefId(ROW_LIMIT), DropCause::Statement);
        assert!(counts.0.is_none());
        counts.record(0, DefId(0), DropCause::Statement);
        assert!(counts.0.is_none());
    }
}
