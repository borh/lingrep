//! Span emission: dedup and the terminal overlap filter.

use super::FastBuild;
use super::dense::PatternIndex;
use super::resource::{MatchResourceError, OutputBudget};
use std::collections::HashSet;

/// A span the dense machine accepted for one definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DenseSpan {
    pub(crate) pattern: PatternIndex,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// Deduplicates accepted spans before applying the overlap filter.
pub(crate) struct MatchSink<'a> {
    dedup: HashSet<DenseSpan, FastBuild>,
    out: Vec<DenseSpan>,
    output: &'a OutputBudget,
}

impl<'a> MatchSink<'a> {
    pub(crate) fn with_output(output: &'a OutputBudget) -> Self {
        Self {
            dedup: HashSet::default(),
            out: Vec::new(),
            output,
        }
    }

    /// Records the first occurrence of each `(pattern, start, end)` span.
    /// Callers validate the span.
    #[inline]
    pub(crate) fn emit(
        &mut self,
        pattern: PatternIndex,
        start: usize,
        end: usize,
    ) -> Result<(), MatchResourceError> {
        self.output.check()?;
        let span = DenseSpan {
            pattern,
            start,
            end,
        };
        if self.dedup.contains(&span) {
            return Ok(());
        }
        self.output.reserve_vec(&mut self.out, 1)?;
        self.dedup.insert(span);
        self.out.push(span);
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<Vec<DenseSpan>, MatchResourceError> {
        filter_spans(self.out, self.output)
    }
}

/// The sweep over one definition's published spans in ascending start order
/// that applies the nested-match rule: a span is dropped when a span of the
/// same definition from an earlier start ends strictly later.
///
/// Spans from one start never drop each other, so a caller publishing several
/// spans from one start tests all of them before it calls [`Self::publish`]
/// for any.
#[derive(Default)]
pub(crate) struct EarlierStarts {
    longest_end: usize,
}

impl EarlierStarts {
    /// Whether a span from an earlier start ends strictly after `end`.
    #[inline]
    pub(crate) const fn extends_past(&self, end: usize) -> bool {
        end < self.longest_end
    }

    #[inline]
    pub(crate) fn publish(&mut self, end: usize) {
        self.longest_end = self.longest_end.max(end);
    }
}

/// For each pattern, discard zero-width spans, keep the longest span from
/// each start, and apply [`EarlierStarts`]. Overlaps between different
/// patterns remain independent. The result is ordered by start, then pattern.
pub(crate) fn filter_spans(
    mut spans: Vec<DenseSpan>,
    output: &OutputBudget,
) -> Result<Vec<DenseSpan>, MatchResourceError> {
    // Public matches always identify at least one consumed token. Nullable
    // expressions remain useful inside sequences, but a top-level epsilon
    // path must not escape as a zero-width match.
    spans.retain(|span| span.start < span.end);
    spans.sort_unstable();
    output.reserve_buffer::<DenseSpan>(spans.len())?;
    let mut filtered = spans
        .chunk_by(|left, right| left.pattern == right.pattern)
        .flat_map(|definition| {
            let mut earlier = EarlierStarts::default();
            definition
                .chunk_by(|left, right| left.start == right.start)
                .filter_map(<[DenseSpan]>::last)
                .filter(move |longest| {
                    let kept = !earlier.extends_past(longest.end);
                    if kept {
                        earlier.publish(longest.end);
                    }
                    kept
                })
                .copied()
        })
        .collect::<Vec<_>>();
    filtered.sort_unstable_by_key(|span| (span.start, span.pattern));
    Ok(filtered)
}

#[cfg(test)]
mod tests {
    use super::{DenseSpan, MatchSink, PatternIndex, filter_spans};

    fn span(start: usize, end: usize) -> DenseSpan {
        DenseSpan {
            pattern: PatternIndex::new(0),
            start,
            end,
        }
    }

    #[test]
    fn emit_dedups_identical_pattern_span_and_pushes_once() {
        let output = super::OutputBudget::default();
        let mut sink = MatchSink::with_output(&output);
        sink.emit(PatternIndex::new(0), 2, 4).unwrap();
        sink.emit(PatternIndex::new(0), 2, 4).unwrap();
        sink.emit(PatternIndex::new(0), 3, 5).unwrap();
        let out = sink.finish().unwrap();
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn finish_applies_the_longest_per_start_overlap_policy() {
        // Two matches at start 0 with ends 1 and 2: only the longer survives.
        let output = super::OutputBudget::default();
        let mut sink = MatchSink::with_output(&output);
        sink.emit(PatternIndex::new(0), 0, 1).unwrap();
        sink.emit(PatternIndex::new(0), 0, 2).unwrap();
        assert_eq!(sink.finish().unwrap(), vec![span(0, 2)]);
    }

    #[test]
    fn overlaps_between_patterns_are_independent_and_ordered_by_start_then_pattern() {
        let other = |start, end| DenseSpan {
            pattern: PatternIndex::new(1),
            ..span(start, end)
        };
        let filtered = filter_spans(
            vec![other(0, 3), span(1, 2), other(1, 2), span(0, 1)],
            &super::OutputBudget::default(),
        )
        .unwrap();
        assert_eq!(filtered, vec![span(0, 1), other(0, 3), span(1, 2)]);
    }

    #[test]
    fn filter_drops_zero_width_spans() {
        assert!(
            filter_spans(vec![span(2, 2)], &super::OutputBudget::default())
                .unwrap()
                .is_empty()
        );
    }
}
