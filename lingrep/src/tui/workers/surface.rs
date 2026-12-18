use std::cmp::Ordering;
use std::io;
use std::sync::Arc;

use lingrep_core::execution::{CancellationFlag, MatchSink, SentenceLocation, SinkControl};
use lingrep_core::fsm::Match;
use lingrep_core::spill::{SortedRunCounts, SpillPolicy};
use serde::{Deserialize, Serialize};

use super::RenderSinkError;
use crate::direct_source::matched_surface;
use crate::tui::cache::SurfaceEntry;
use crate::tui::paged_store::{PagedStore, PagedStoreWriter};

const MAX_BUFFERED_SURFACES: usize = 4_096;
const MERGE_FAN_IN: usize = 16;

pub(super) struct SurfaceSink {
    pattern: String,
    counts: SortedRunCounts<String>,
}

impl SurfaceSink {
    pub(super) fn new(
        pattern: String,
        budget: Arc<lingrep_core::spill::TempBudget>,
    ) -> io::Result<Self> {
        Ok(Self {
            pattern,
            counts: SortedRunCounts::with_policy(
                SpillPolicy {
                    max_pending_bytes: usize::MAX,
                    max_pending_keys: MAX_BUFFERED_SURFACES,
                    merge_fan_in: MERGE_FAN_IN,
                },
                budget,
            )?,
        })
    }

    /// Orders the tallied forms into a paged store, failing once `cancel`
    /// is set.
    pub(super) fn finish(
        self,
        budget: Arc<lingrep_core::spill::TempBudget>,
        cancel: &CancellationFlag,
    ) -> io::Result<Arc<PagedStore<SurfaceEntry>>> {
        let uncancelled = || {
            if cancel.is_cancelled() {
                Err(io::Error::other("processing cancelled"))
            } else {
                Ok(())
            }
        };
        let Self { mut counts, .. } = self;
        let mut ordered = SortedRunCounts::with_policy(
            SpillPolicy {
                max_pending_bytes: usize::MAX,
                max_pending_keys: MAX_BUFFERED_SURFACES,
                merge_fan_in: MERGE_FAN_IN,
            },
            budget.clone(),
        )?;
        counts.visit_sorted(|form, count| {
            uncancelled()?;
            ordered.add(
                SurfaceOrder {
                    count,
                    form: form.clone(),
                },
                1,
            )
        })?;
        drop(counts);

        let mut writer = PagedStoreWriter::new(budget)?;
        ordered.visit_sorted(|entry, _| {
            uncancelled()?;
            writer.push(&SurfaceEntry {
                form: entry.form.clone(),
                count: u64::try_from(entry.count)
                    .map_err(|_| io::Error::other("surface count exceeds u64"))?,
            })
        })?;
        drop(ordered);
        writer.finish()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct SurfaceOrder {
    count: usize,
    form: String,
}

impl PartialOrd for SurfaceOrder {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SurfaceOrder {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .count
            .cmp(&self.count)
            .then_with(|| self.form.as_bytes().cmp(other.form.as_bytes()))
    }
}

impl MatchSink for SurfaceSink {
    type Error = RenderSinkError;

    fn push(
        &mut self,
        location: &SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, RenderSinkError> {
        // Scoped to one pattern; the rest of the catalog's matches are
        // discarded. A match contributes one record however many token forms
        // it tallies — the unit is the match, not the token.
        let mut records_emitted = 0usize;
        for matched in matches
            .iter()
            .filter(|matched| matched.pattern.as_str() == self.pattern)
        {
            for token_index in matched.start..matched.end {
                let text = matched_surface(sentence, token_index..token_index + 1, location)
                    .map_err(RenderSinkError::Display)?;
                self.counts.add(text, 1).map_err(RenderSinkError::Storage)?;
            }
            records_emitted += 1;
        }
        Ok(SinkControl::Continue { records_emitted })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_entries_are_count_descending_then_byte_ordered() {
        let budget = Arc::new(lingrep_core::spill::TempBudget::new(u64::MAX));
        let mut sink = SurfaceSink::new("p".into(), budget.clone()).unwrap();
        sink.counts.add("low".into(), 2).unwrap();
        sink.counts.add("high".into(), 7).unwrap();
        sink.counts.add("middle".into(), 5).unwrap();
        let store = sink.finish(budget, &CancellationFlag::new()).unwrap();
        assert_eq!(
            store.read_page(0).unwrap(),
            [
                SurfaceEntry {
                    form: "high".into(),
                    count: 7
                },
                SurfaceEntry {
                    form: "middle".into(),
                    count: 5
                },
                SurfaceEntry {
                    form: "low".into(),
                    count: 2
                }
            ]
        );
    }

    #[test]
    fn high_cardinality_surface_store_is_exact_ordered_and_releases_shared_budget() {
        let budget = Arc::new(lingrep_core::spill::TempBudget::new(u64::MAX));
        let mut sink = SurfaceSink::new("p".into(), budget.clone()).unwrap();
        let unique = 5_000;
        for index in 0..unique {
            sink.counts
                .add(format!("surface-{index:05}"), index % 7 + 1)
                .unwrap();
        }
        let store = sink
            .finish(budget.clone(), &CancellationFlag::new())
            .unwrap();
        assert_eq!(store.len(), unique as u64);
        let mut all = Vec::with_capacity(unique);
        for page in 0..unique.div_ceil(crate::tui::paged_store::DEFAULT_PAGE_ROWS) {
            all.extend(store.read_page(page as u64).unwrap());
        }
        assert_eq!(all.len(), unique);
        assert!(all.windows(2).all(|pair| {
            pair[0].count > pair[1].count
                || (pair[0].count == pair[1].count
                    && pair[0].form.as_bytes() <= pair[1].form.as_bytes())
        }));
        assert!(
            budget.peak_used_bytes() > budget.used_bytes(),
            "external aggregation phases and final paged data must share one high-water mark"
        );
        drop(store);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn ordering_a_cancelled_scan_stops_and_releases_its_temporary_storage() {
        let budget = Arc::new(lingrep_core::spill::TempBudget::new(u64::MAX));
        let mut sink = SurfaceSink::new("p".into(), budget.clone()).unwrap();
        for index in 0..5_000 {
            sink.counts.add(format!("surface-{index:05}"), 1).unwrap();
        }
        let cancel = CancellationFlag::new();
        cancel.cancel();
        assert!(sink.finish(budget.clone(), &cancel).is_err());
        assert_eq!(budget.used_bytes(), 0);
    }
}
