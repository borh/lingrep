//! Span emission: dedup and the terminal overlap filter.

use super::FastBuild;
use super::dense::PatternIndex;
use super::resource::{MatchResourceError, OutputBudget};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

/// A span the dense machine accepted for one definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DenseSpan {
    pub(crate) pattern: PatternIndex,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

pub(crate) struct MatchSink<'a>(SpanStorage<'a>);

enum SpanStorage<'a> {
    Buffered(BufferedSpans<'a>),
    Longest(LongestEnds<'a>),
}

impl<'a> MatchSink<'a> {
    pub(crate) fn with_output(output: &'a OutputBudget, sentence_len: usize) -> Self {
        const MIN_AGGREGATION_TOKENS: usize = 256;
        let storage = if sentence_len < MIN_AGGREGATION_TOKENS {
            SpanStorage::Buffered(BufferedSpans::new(output))
        } else {
            SpanStorage::Longest(LongestEnds::new(output))
        };
        Self(storage)
    }

    #[inline]
    pub(crate) fn emit(
        &mut self,
        pattern: PatternIndex,
        start: usize,
        end: usize,
    ) -> Result<(), MatchResourceError> {
        match &mut self.0 {
            SpanStorage::Buffered(sink) => sink.emit(pattern, start, end),
            SpanStorage::Longest(sink) => sink.emit(pattern, start, end),
        }
    }

    pub(crate) fn finish(self) -> Result<Vec<DenseSpan>, MatchResourceError> {
        match self.0 {
            SpanStorage::Buffered(sink) => sink.finish(),
            SpanStorage::Longest(sink) => sink.finish(),
        }
    }
}

/// Deduplicates accepted spans before applying the overlap filter.
struct BufferedSpans<'a> {
    /// Lazily allocated only when a sentence emits more than `INLINE_DEDUP_LIMIT`
    /// spans; short sentences scan `out` linearly with zero hash-table allocation.
    dedup: Option<HashSet<DenseSpan, FastBuild>>,
    out: Vec<DenseSpan>,
    output: &'a OutputBudget,
}

impl<'a> BufferedSpans<'a> {
    const INLINE_DEDUP_LIMIT: usize = 16;

    fn new(output: &'a OutputBudget) -> Self {
        Self {
            dedup: None,
            out: Vec::new(),
            output,
        }
    }

    /// Records the first occurrence of each `(pattern, start, end)` span.
    /// Callers validate the span.
    #[inline]
    fn emit(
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
        if let Some(dedup) = &mut self.dedup {
            if dedup.contains(&span) {
                return Ok(());
            }
            self.output.reserve_vec(&mut self.out, 1)?;
            dedup.insert(span);
            self.out.push(span);
            return Ok(());
        }
        if self.out.contains(&span) {
            return Ok(());
        }
        self.output.reserve_vec(&mut self.out, 1)?;
        self.out.push(span);
        if self.out.len() == Self::INLINE_DEDUP_LIMIT {
            let mut dedup = HashSet::with_capacity_and_hasher(
                Self::INLINE_DEDUP_LIMIT * 2,
                FastBuild::default(),
            );
            dedup.extend(self.out.iter().copied());
            self.dedup = Some(dedup);
        }
        Ok(())
    }

    fn finish(self) -> Result<Vec<DenseSpan>, MatchResourceError> {
        filter_spans(self.out, self.output)
    }
}

/// Keeps the longest acceptance per pattern and start. Ends arrive in order.
struct LongestEnds<'a> {
    longest: HashMap<(PatternIndex, usize), usize, FastBuild>,
    distinct: usize,
    nonempty: usize,
    charged_capacity: usize,
    output: &'a OutputBudget,
}

impl<'a> LongestEnds<'a> {
    fn new(output: &'a OutputBudget) -> Self {
        Self {
            longest: HashMap::default(),
            distinct: 0,
            nonempty: 0,
            charged_capacity: 0,
            output,
        }
    }

    #[inline]
    fn emit(
        &mut self,
        pattern: PatternIndex,
        start: usize,
        end: usize,
    ) -> Result<(), MatchResourceError> {
        self.output.check()?;
        let entry = self.longest.entry((pattern, start));
        match entry {
            Entry::Occupied(entry) if *entry.get() == end => return Ok(()),
            Entry::Occupied(mut entry) => {
                debug_assert!(*entry.get() < end);
                entry.insert(end);
            }
            Entry::Vacant(entry) => {
                entry.insert(end);
            }
        }
        // Keep the raw-span budget independent of which spans survive overlap
        // filtering, with the same capacity charges as the original span list.
        if self.distinct == self.charged_capacity {
            let capacity = self.charged_capacity.saturating_mul(2).max(4);
            self.output.reserve_buffer::<DenseSpan>(capacity)?;
            self.charged_capacity = capacity;
        }
        self.distinct += 1;
        self.nonempty += usize::from(start < end);
        Ok(())
    }

    fn finish(self) -> Result<Vec<DenseSpan>, MatchResourceError> {
        self.output.reserve_buffer::<DenseSpan>(self.nonempty)?;
        let spans = self
            .longest
            .into_iter()
            .map(|((pattern, start), end)| DenseSpan {
                pattern,
                start,
                end,
            })
            .collect();
        Ok(retain_spans(spans))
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
    if spans.len() <= 1 {
        return Ok(spans);
    }
    spans.sort_unstable();
    output.reserve_buffer::<DenseSpan>(spans.len())?;
    let mut write = 0usize;
    let mut read = 0usize;
    while read < spans.len() {
        let pattern = spans[read].pattern;
        let mut earlier = EarlierStarts::default();
        while read < spans.len() && spans[read].pattern == pattern {
            let start = spans[read].start;
            let mut longest = spans[read];
            read += 1;
            while read < spans.len() && spans[read].pattern == pattern && spans[read].start == start
            {
                longest = spans[read];
                read += 1;
            }
            if !earlier.extends_past(longest.end) {
                earlier.publish(longest.end);
                spans[write] = longest;
                write += 1;
            }
        }
    }
    spans.truncate(write);
    spans.sort_unstable_by_key(|span| (span.start, span.pattern));
    Ok(spans)
}

fn retain_spans(mut spans: Vec<DenseSpan>) -> Vec<DenseSpan> {
    spans.sort_unstable_by_key(|span| (span.pattern, span.start));
    let mut previous_pattern = None;
    let mut earlier = EarlierStarts::default();
    spans.retain(|span| {
        if span.start >= span.end {
            return false;
        }
        if previous_pattern != Some(span.pattern) {
            earlier = EarlierStarts::default();
            previous_pattern = Some(span.pattern);
        }
        if earlier.extends_past(span.end) {
            return false;
        }
        earlier.publish(span.end);
        true
    });
    spans.sort_unstable_by_key(|span| (span.start, span.pattern));
    spans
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
        let mut sink = MatchSink::with_output(&output, 8);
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
        let mut sink = MatchSink::with_output(&output, 8);
        sink.emit(PatternIndex::new(0), 0, 1).unwrap();
        sink.emit(PatternIndex::new(0), 0, 2).unwrap();
        assert_eq!(sink.finish().unwrap(), vec![span(0, 2)]);
    }

    #[test]
    fn longest_ends_preserve_equal_end_starts_and_raw_span_budget() {
        let output = super::OutputBudget::new(4096);
        let mut sink = MatchSink::with_output(&output, 512);
        for (start, end) in [(0, 1), (0, 2), (1, 2), (0, 3), (1, 3), (2, 3), (2, 3)] {
            sink.emit(PatternIndex::new(0), start, end).unwrap();
        }
        assert_eq!(sink.finish().unwrap(), [span(0, 3), span(1, 3), span(2, 3)]);
        assert_eq!(
            output.allocated_bytes(),
            (4 + 8 + 6) * std::mem::size_of::<DenseSpan>()
        );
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
