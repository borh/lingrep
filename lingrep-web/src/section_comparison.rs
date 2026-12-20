//! Catalog-wide pattern-by-section distribution table on a shared scale.
//!
//! Projects the row-major `patterns × slots` counts stored in
//! [`SectionTally`](crate::section_tally::SectionTally) into a table whose
//! cell intensities are scaled to the table maximum rather than each row's
//! own maximum.

use std::collections::HashSet;

use crate::section_tally::{SectionAvailability, SectionSlot};
use crate::snapshot::PatternDescriptor;

/// Maximum number of labelled sections carried as columns.
///
/// Columns are chosen by section size rather than pattern counts so the
/// displayed set depends only on the corpus.
pub const COMPARISON_SECTION_LIMIT: usize = 12;

/// One section column and its observed sentence count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparisonColumn {
    pub label: String,
    /// Sentences observed in this section, used as the rate denominator.
    pub universe: u64,
}

/// One pattern's count in one section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparisonCell {
    pub count: u64,
    /// Percent of the table maximum, shared across all rows.
    pub intensity: u64,
    /// Tenths of a percent of the section's universe.
    pub rate_tenths: u64,
    /// Percentage string formatted from `rate_tenths`.
    pub rate_label: String,
}

/// One pattern row across the displayed columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparisonRow {
    pub pattern_key: usize,
    pub pattern_name: String,
    pub cells: Vec<ComparisonCell>,
    /// Total count for this pattern across the displayed columns.
    pub displayed_total: u64,
}

/// Catalog-wide pattern-by-section comparison table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionComparison {
    pub columns: Vec<ComparisonColumn>,
    pub rows: Vec<ComparisonRow>,
    /// Count of labelled sections omitted by [`COMPARISON_SECTION_LIMIT`].
    pub hidden_sections: usize,
    /// Largest cell count in the table; `0` when no pattern matched in any
    /// displayed section.
    pub max_count: u64,
}

impl SectionComparison {
    /// Returns `None` for a rejected section projection, an unlabelled corpus, or fewer than two patterns with labelled counts.
    #[must_use]
    pub fn new(sections: &SectionAvailability, patterns: &[PatternDescriptor]) -> Option<Self> {
        Self::selected(sections, patterns, None)
    }

    /// The rows with at least `minimum` occurrences in the displayed sections,
    /// and how many rows that leaves out.
    #[must_use]
    pub fn with_minimum_occurrences(&self, minimum: u64) -> (Self, usize) {
        let rows = self
            .rows
            .iter()
            .filter(|row| row.displayed_total >= minimum)
            .cloned()
            .collect::<Vec<_>>();
        let omitted = self.rows.len() - rows.len();
        let max_count = rows
            .iter()
            .flat_map(|row| row.cells.iter().map(|cell| cell.count))
            .max()
            .unwrap_or(0);
        (
            Self {
                columns: self.columns.clone(),
                rows,
                hidden_sections: self.hidden_sections,
                max_count,
            },
            omitted,
        )
    }

    #[must_use]
    pub fn selected(
        sections: &SectionAvailability,
        patterns: &[PatternDescriptor],
        selected_labels: Option<&[String]>,
    ) -> Option<Self> {
        let selection = lingrep_core::fsm::metadata_projection::PatternMetadataSelection::default();
        let projection = selection.project(&metadata_patterns(patterns)).ok()?;
        Self::projected(sections, selected_labels, &projection)
            .filter(|comparison| comparison.rows.len() >= 2)
    }

    #[must_use]
    pub fn projected(
        sections: &SectionAvailability,
        selected_labels: Option<&[String]>,
        projection: &lingrep_core::fsm::metadata_projection::MetadataProjection,
    ) -> Option<Self> {
        let SectionAvailability::Available(tally) = sections else {
            return None;
        };
        let selected =
            selected_labels.map(|labels| labels.iter().map(String::as_str).collect::<HashSet<_>>());

        // Rank columns by section size so column selection depends only on the
        // corpus.
        let mut labelled = tally
            .slots()
            .iter()
            .enumerate()
            .filter_map(|(slot, descriptor)| match descriptor {
                SectionSlot::Label(label) => Some((slot, label.clone(), tally.universe(slot))),
                SectionSlot::None => None,
            })
            .filter(|(_, _, universe)| *universe > 0)
            .filter(|(_, label, _)| {
                selected
                    .as_ref()
                    .is_none_or(|set| set.contains(label.as_str()))
            })
            .collect::<Vec<_>>();
        if labelled.is_empty() {
            return None;
        }
        labelled.sort_by(|left, right| right.2.cmp(&left.2).then_with(|| left.1.cmp(&right.1)));
        let hidden_sections = labelled.len().saturating_sub(COMPARISON_SECTION_LIMIT);
        labelled.truncate(COMPARISON_SECTION_LIMIT);

        let mut max_count = 0u64;
        let mut rows = Vec::new();
        for row in &projection.rows {
            let counts = labelled
                .iter()
                .map(|(slot, _, _)| {
                    row.members
                        .iter()
                        .map(|member| {
                            tally.count(
                                crate::snapshot::PatternKey::new(*member as usize)
                                    .expect("published pattern key"),
                                *slot,
                            )
                        })
                        .sum()
                })
                .collect::<Vec<_>>();
            let displayed_total = counts.iter().copied().fold(0u64, u64::saturating_add);
            if displayed_total == 0 {
                continue;
            }
            max_count = max_count.max(counts.iter().copied().max().unwrap_or(0));
            rows.push((row, counts, displayed_total));
        }
        if rows.is_empty() {
            return None;
        }

        let columns = labelled
            .iter()
            .map(|(_, label, universe)| ComparisonColumn {
                label: label.clone(),
                universe: *universe,
            })
            .collect::<Vec<_>>();
        let rows = rows
            .into_iter()
            .map(|(pattern, counts, displayed_total)| ComparisonRow {
                pattern_key: pattern.members[0] as usize,
                pattern_name: pattern.name.clone(),
                cells: counts
                    .iter()
                    .zip(columns.iter())
                    .map(|(count, column)| {
                        let rate_tenths = scale(*count, column.universe, 1_000);
                        ComparisonCell {
                            count: *count,
                            intensity: scale(*count, max_count, 100),
                            rate_tenths,
                            rate_label: format!("{}.{}%", rate_tenths / 10, rate_tenths % 10),
                        }
                    })
                    .collect(),
                displayed_total,
            })
            .collect();

        Some(Self {
            columns,
            rows,
            hidden_sections,
            max_count,
        })
    }
}

pub(crate) fn metadata_patterns(
    patterns: &[PatternDescriptor],
) -> Vec<lingrep_core::fsm::metadata_projection::MetadataPattern> {
    patterns
        .iter()
        .map(
            |pattern| lingrep_core::fsm::metadata_projection::MetadataPattern {
                ordinal: pattern.key.index() as u64,
                ambiguous: pattern.metadata_conflicts.iter().cloned().collect(),
                name: pattern.name.clone(),
                strings: pattern
                    .metadata
                    .iter()
                    .filter_map(|(key, value)| match value {
                        crate::snapshot::PatternMetadataValue::String(value) => {
                            Some((key.clone(), value.clone()))
                        }
                        _ => None,
                    })
                    .collect(),
            },
        )
        .collect()
}

/// Returns `value * factor / total` rounded to nearest, saturating on overflow
/// and returning `0` when `total == 0`.
pub(crate) fn scale(value: u64, total: u64, factor: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    let numerator = u128::from(value) * u128::from(factor) + u128::from(total) / 2;
    u64::try_from(numerator / u128::from(total)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::section_tally::{SpanEvent, SpanEvents, build};
    use crate::snapshot::{PatternKey, test_catalog};

    /// Builds section counts from `(slot, sentence_count)` spans laid end to
    /// end and per-sentence matching pattern ordinals.
    fn section_counts(
        labels: &[&str],
        spans: &[(u32, u64)],
        matches: &[&[usize]],
    ) -> SectionAvailability {
        let coverage = labels
            .iter()
            .map(|label| lingrep_corpus::SectionCoverage {
                label: (*label).to_string(),
                coverage: 1,
            })
            .collect::<Vec<_>>();
        let mut events = Vec::new();
        let mut cursor = 0u64;
        for (slot, count) in spans {
            events.push(SpanEvent {
                slot: *slot,
                first: cursor,
                end: cursor + count,
            });
            cursor += count;
        }
        let mut builder = build(&coverage, 4, SpanEvents::from_events(events))
            .expect("the fixture vocabulary fits");
        for (ordinal, matched) in matches.iter().enumerate() {
            let keys = matched
                .iter()
                .map(|index| PatternKey::new(*index).unwrap())
                .collect::<Vec<_>>();
            builder.observe(ordinal as u64, &keys, &[]).unwrap();
        }
        SectionAvailability::Available(builder.finish().expect("the stream ends cleanly"))
    }

    #[test]
    fn intensity_is_scaled_to_the_table_not_to_each_row() {
        let sections = section_counts(
            &["methods", "results"],
            &[(0, 2), (1, 2)],
            &[&[0], &[0], &[0, 1], &[]],
        );
        let comparison = SectionComparison::new(&sections, &test_catalog(&["a", "b"]))
            .expect("two patterns with labelled counts");

        assert_eq!(comparison.max_count, 2);
        let a = &comparison.rows[0];
        let b = &comparison.rows[1];
        assert_eq!(a.cells[0].intensity, 100, "2 of the table maximum 2");
        assert_eq!(b.cells[1].intensity, 50, "1 of the table maximum 2");
    }

    #[test]
    fn a_rate_reads_against_the_section_rather_than_the_table() {
        let sections = section_counts(
            &["methods", "results"],
            &[(0, 4), (1, 2)],
            &[&[0], &[0], &[], &[], &[0], &[1]],
        );
        let comparison = SectionComparison::new(&sections, &test_catalog(&["a", "b"]))
            .expect("two patterns with labelled counts");
        let a = &comparison.rows[0];
        assert_eq!(a.cells[0].count, 2, "two of four methods sentences");
        assert_eq!(a.cells[0].rate_tenths, 500, "50.0% of methods");
        assert_eq!(a.cells[1].count, 1, "one of two results sentences");
        assert_eq!(a.cells[1].rate_tenths, 500, "50.0% of results");
    }

    #[test]
    fn columns_are_cut_by_section_size_not_by_any_pattern() {
        let labels = (0..COMPARISON_SECTION_LIMIT + 2)
            .map(|index| format!("s{index:02}"))
            .collect::<Vec<_>>();
        let borrowed = labels.iter().map(String::as_str).collect::<Vec<_>>();
        let spans = (0..borrowed.len())
            .map(|slot| (slot as u32, slot as u64 + 1))
            .collect::<Vec<_>>();
        let sentences = spans.iter().map(|(_, count)| count).sum::<u64>() as usize;
        let matches = vec![&[0usize, 1usize][..]; sentences];
        let sections = section_counts(&borrowed, &spans, &matches);
        let comparison = SectionComparison::new(&sections, &test_catalog(&["a", "b"]))
            .expect("two patterns with labelled counts");

        assert_eq!(comparison.columns.len(), COMPARISON_SECTION_LIMIT);
        assert_eq!(comparison.hidden_sections, 2);
        assert_eq!(
            comparison.columns[0].label, "s13",
            "largest section first, and the cut is by size"
        );
        assert!(
            !comparison
                .columns
                .iter()
                .any(|column| column.label == "s00"),
            "the two smallest sections are the ones dropped"
        );
    }

    #[test]
    fn one_comparable_pattern_is_not_a_comparison() {
        let sections = section_counts(&["methods"], &[(0, 2)], &[&[0], &[0]]);
        assert!(
            SectionComparison::new(&sections, &test_catalog(&["a", "b"])).is_none(),
            "`b` has no labelled count, so there is one row and nothing to compare"
        );
    }

    #[test]
    fn a_rejected_projection_has_nothing_to_compare() {
        let rejected =
            SectionAvailability::VocabularyTooLarge(crate::section_tally::SectionRefusal {
                labels: 100,
                patterns: 100,
            });
        assert!(SectionComparison::new(&rejected, &test_catalog(&["a"])).is_none());
    }
}
