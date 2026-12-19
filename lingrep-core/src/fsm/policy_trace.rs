//! Capacity-bounded per-record policy execution traces.
//!
//! Collection stops at the record limit and sets [`PolicyTrace::truncated`];
//! sentence labels are caller-supplied strings so this module does not depend
//! on `execution`.

use compact_str::CompactString;

/// Outcome of one policy statement for one record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TracedOutcome {
    /// The statement's subject did not select this record.
    NotSelected,
    /// Selected and kept unchanged.
    Kept,
    /// Selected and removed from publication.
    Dropped,
    /// A `detach` narrowed the published span while leaving raw geometry unchanged.
    Narrowed {
        start: usize,
        end: usize,
        captures_dropped: u32,
    },
}

/// Trace of one record across a policy program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TracedRecord {
    /// Caller-supplied label for this record's sentence, or empty.
    pub sentence: CompactString,
    /// Authored definition name matched by statement subjects; unaffected by
    /// relabeling.
    pub definition: CompactString,
    /// Raw inclusive start token index.
    pub raw_start: usize,
    /// Raw exclusive end token index.
    pub raw_end: usize,
    /// `(statement_index, outcome)` pairs in statement order, stopping at the
    /// statement that dropped the record.
    pub decisions: Vec<(usize, TracedOutcome)>,
}

/// Capacity-bounded collector for per-record policy explanations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyTrace {
    capacity: usize,
    records: Vec<TracedRecord>,
    truncated: bool,
    sentence: CompactString,
}

impl PolicyTrace {
    /// Creates a collector that records at most `capacity` records; zero
    /// collects nothing.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity,
            records: Vec::new(),
            truncated: false,
            sentence: CompactString::default(),
        }
    }

    /// Sets the sentence label attached to records opened until the next call.
    pub fn begin_sentence(&mut self, label: &str) {
        self.sentence = CompactString::new(label);
    }

    /// Records collected so far, in the order opened.
    #[must_use]
    pub fn records(&self) -> &[TracedRecord] {
        &self.records
    }

    /// Returns whether collection stopped at capacity.
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub(crate) fn open(
        &mut self,
        definition: &str,
        raw_start: usize,
        raw_end: usize,
    ) -> Option<usize> {
        if self.records.len() >= self.capacity {
            self.truncated = true;
            return None;
        }
        self.records.push(TracedRecord {
            sentence: self.sentence.clone(),
            definition: CompactString::new(definition),
            raw_start,
            raw_end,
            decisions: Vec::new(),
        });
        Some(self.records.len() - 1)
    }

    /// Appends one statement's outcome to an open record; ignores unknown
    /// record indices.
    pub(crate) fn observe(&mut self, record: usize, statement: usize, outcome: TracedOutcome) {
        if let Some(traced) = self.records.get_mut(record) {
            traced.decisions.push((statement, outcome));
        }
    }
}
