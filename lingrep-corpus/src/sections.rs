use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use futures::StreamExt;
use lingrep_core::execution::CancellationFlag;
use lingrep_core::spill::{SortedDrain, SortedRunCounts, SpillPolicy, TempBudget};

use crate::{CorpusError, MAX_SECTION_LABELS, ProvenanceView};

/// A half-open range of corpus sentence ordinals for one section label.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct SectionSpan {
    pub first: u64,
    pub slot: u32,
    pub end: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionOverlap {
    Union,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SectionSweepError<E> {
    #[error("sentence ordinals must not decrease: {previous} then {found}")]
    OutOfOrderSentence { previous: u64, found: u64 },
    #[error("section slot {slot} already had an open span at sentence {ordinal}")]
    OverlappingSpan { slot: u32, ordinal: u64 },
    #[error("{0}")]
    Stream(E),
}

impl<E> From<E> for SectionSweepError<E> {
    fn from(error: E) -> Self {
        Self::Stream(error)
    }
}

/// Only overlaps active at an admitted sentence count toward the overlap policy.
#[derive(Debug)]
pub struct SectionSweep {
    overlap: SectionOverlap,
    ends: Box<[u64]>,
    active: Vec<u32>,
    previous: Option<u64>,
    pending: Option<SectionSpan>,
}

impl SectionSweep {
    pub fn new(slots: usize, overlap: SectionOverlap) -> Self {
        Self {
            overlap,
            ends: vec![0; slots].into_boxed_slice(),
            active: Vec::new(),
            previous: None,
            pending: None,
        }
    }

    /// Supply spans in nondecreasing start order and strictly increasing sentence ordinals.
    /// On error abandon the sweep. A successful advance may read one span past the sentence.
    pub fn advance<E>(
        &mut self,
        ordinal: u64,
        mut next: impl FnMut() -> Result<Option<SectionSpan>, E>,
    ) -> Result<(), SectionSweepError<E>> {
        if let Some(previous) = self.previous
            && ordinal <= previous
        {
            return Err(SectionSweepError::OutOfOrderSentence {
                previous,
                found: ordinal,
            });
        }
        self.previous = Some(ordinal);
        self.active
            .retain(|&slot| self.ends[slot as usize] > ordinal);
        loop {
            let span = match self.pending.take() {
                Some(span) => span,
                None => match next()? {
                    Some(span) => span,
                    None => return Ok(()),
                },
            };
            if span.first > ordinal {
                self.pending = Some(span);
                return Ok(());
            }
            if span.end <= ordinal {
                continue;
            }
            let slot = span.slot;
            let Some(end) = self.ends.get_mut(slot as usize) else {
                return Err(SectionSweepError::OverlappingSpan { slot, ordinal });
            };
            if *end <= ordinal {
                self.active.push(slot);
            } else if self.overlap == SectionOverlap::Reject {
                return Err(SectionSweepError::OverlappingSpan { slot, ordinal });
            }
            *end = (*end).max(span.end);
        }
    }

    pub fn active_slots(&self) -> &[u32] {
        &self.active
    }
}

/// Ordered section membership for a scan that admits a subset of corpus sentences.
pub struct SectionSpans {
    sweep: SectionSweep,
    spans: SortedDrain<SectionSpan>,
    cancel: CancellationFlag,
}

fn check_cancelled(cancel: &CancellationFlag) -> io::Result<()> {
    if cancel.is_cancelled() {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "section scan cancelled",
        ))
    } else {
        Ok(())
    }
}

impl SectionSpans {
    /// Returns labels in coverage order and coalesces overlapping spans of the same label.
    /// Spill runs reserve space from `budget` until consumed or dropped.
    pub async fn read(
        view: &ProvenanceView,
        max_pending_keys: usize,
        budget: Arc<TempBudget>,
        cancel: &CancellationFlag,
    ) -> Result<(Vec<String>, Self), CorpusError> {
        Self::read_with_fan_in(view, max_pending_keys, 2, budget, cancel).await
    }

    /// Like [`Self::read`], with room for `merge_fan_in` input files and one output per merge.
    pub async fn read_with_fan_in(
        view: &ProvenanceView,
        max_pending_keys: usize,
        merge_fan_in: usize,
        budget: Arc<TempBudget>,
        cancel: &CancellationFlag,
    ) -> Result<(Vec<String>, Self), CorpusError> {
        if merge_fan_in < 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "section span merge requires at least two inputs",
            )
            .into());
        }
        if max_pending_keys == 0 {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "empty section span buffer").into(),
            );
        }
        check_cancelled(cancel)?;
        let labels: Vec<_> = view
            .section_coverage(MAX_SECTION_LABELS)
            .await?
            .into_iter()
            .map(|entry| entry.label)
            .collect();
        let positions: HashMap<_, _> = labels
            .iter()
            .zip(0u32..)
            .map(|(label, slot)| (label.as_str(), slot))
            .collect();
        let mut spans = SortedRunCounts::with_policy(
            SpillPolicy {
                max_pending_bytes: usize::MAX,
                max_pending_keys,
                merge_fan_in,
            },
            budget,
        )?;
        spans.set_cancellation(cancel.clone());
        let mut rows = view.covered_region_spans();
        while let Some(row) = rows.next().await {
            check_cancelled(cancel)?;
            let row = row?;
            if let Some(&slot) = positions.get(row.label.as_str()) {
                spans.add(
                    SectionSpan {
                        slot,
                        first: row.first_sentence,
                        end: row.end_sentence,
                    },
                    1,
                )?;
            }
        }
        let sweep = SectionSweep::new(labels.len(), SectionOverlap::Union);
        Ok((
            labels,
            Self {
                sweep,
                spans: spans.into_sorted_drain()?,
                cancel: cancel.clone(),
            },
        ))
    }

    /// Call once per admitted sentence in strictly increasing corpus order.
    pub fn active_slots(&mut self, ordinal: u64) -> io::Result<&[u32]> {
        self.sweep
            .advance(ordinal, || {
                check_cancelled(&self.cancel)?;
                self.spans
                    .next_entry()
                    .map(|entry| entry.map(|(span, _)| span))
            })
            .map_err(|error| match error {
                SectionSweepError::Stream(source) => source,
                other => io::Error::other(other),
            })?;
        Ok(self.sweep.active_slots())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[hegel::test(test_cases = 200, derandomize = true)]
    fn union_matches_half_open_intervals_across_admission_gaps(tc: hegel::TestCase) {
        use hegel::generators as g;
        let mut spans = tc
            .draw(g::vecs(g::integers::<u16>()).max_size(100))
            .into_iter()
            .map(|bits| {
                let first = u64::from(bits % 32);
                SectionSpan {
                    first,
                    end: first + u64::from((bits >> 5) % 16) + 1,
                    slot: u32::from((bits >> 9) % 5),
                }
            })
            .collect::<Vec<_>>();
        spans.sort_unstable_by_key(|event| event.first);
        let mut events = spans.iter().copied();
        let mut sweep = SectionSweep::new(5, SectionOverlap::Union);
        let admitted = tc.draw(g::integers::<u32>());
        for ordinal in (0..32).filter(|i| admitted & (1 << i) != 0) {
            sweep
                .advance(ordinal, || Ok::<_, ()>(events.next()))
                .expect("sorted input");
            let mut actual = sweep.active_slots().to_vec();
            actual.sort_unstable();
            let expected = (0..5)
                .filter(|&slot| {
                    spans
                        .iter()
                        .any(|span| span.slot == slot && (span.first..span.end).contains(&ordinal))
                })
                .collect::<Vec<_>>();
            assert_eq!(actual, expected);
        }
    }
}
