//! Counts at the document and sentence grains for a scoped reader.

use std::io;

use crate::scope::{ScopeOverflow, ScopeUniverse, Verdict};

/// Admission counts at both grains for a scoped direct run.
///
/// Each field counts events observed by the reader. On the direct path, the
/// denominator is finalized when the stream ends, so callers read these counts
/// at completion rather than as a running fraction.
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
