//! Counts at the document and sentence grains for a scoped reader.

use std::io;

use crate::scope::{ScopeOverflow, ScopeUniverse, Verdict};

/// A scoped direct run's admission counts, at both grains.
///
/// Every field is a count of events the reader observed. On the direct path
/// the denominator is not known until the stream ends, so these are read at
/// completion and never published as a running fraction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScopeCounts {
    pub documents: ScopeUniverse,
    pub sentences: ScopeUniverse,
}

impl ScopeCounts {
    pub(crate) fn record_document(&mut self, verdict: Verdict) -> io::Result<()> {
        self.documents.record(verdict, 1).map_err(overflow)
    }

    pub(crate) fn record_sentence(&mut self, verdict: Verdict) -> io::Result<()> {
        self.sentences.record(verdict, 1).map_err(overflow)
    }
}

fn overflow(_: ScopeOverflow) -> io::Error {
    io::Error::other("scope accounting overflowed")
}
