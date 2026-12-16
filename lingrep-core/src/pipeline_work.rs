//! Work performed by one instrumented process, including retries and speculative
//! worker activity. Read the counters after joining workers. They are neither
//! publication totals nor a timing benchmark.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

macro_rules! counters {
    ($($name:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Counter {
            $($name),+
        }

        impl Counter {
            fn cell(self) -> &'static AtomicU64 {
                match self {
                    $(Self::$name => {
                        static COUNT: AtomicU64 = AtomicU64::new(0);
                        &COUNT
                    }),+
                }
            }
        }

        #[must_use]
        pub fn snapshot() -> BTreeMap<Counter, u64> {
            [$(Counter::$name),+]
                .map(|counter| (counter, counter.cell().load(Ordering::Relaxed)))
                .into()
        }
    };
}

counters!(
    PreparedProjectedColumns,
    PreparedStringsMaterialized,
    PreparedStringBytes,
    CandidateCopies,
    CandidateSlotsCopied,
    HistoryEntriesCopied,
    HistoryEntriesAdded,
    GraphIndexesBuilt,
    GraphAdjacencyLookups,
    CapturesMaterialized,
    PolicyMatchesMoved,
    PolicyMatchesCloned,
    PolicyComponentsCloned,
    JsonTokensEncoded,
    JsonTokensReused,
    SummaryValuesInterned,
    SummaryValuesReused,
    SummaryKeysExpanded,
    WindowPartialKeys,
    WindowRowsMaterialized,
    SpillRecordsEncoded,
    SpillRecordsDecoded,
    SpillRuns,
    SpillMerges,
    SpillRunBytes,
    SpillPeakPendingKeys,
    PostingsDirectoryHeapBytes,
);

pub fn add(counter: Counter, amount: usize) {
    counter.cell().fetch_add(amount as u64, Ordering::Relaxed);
}

pub(crate) fn observe_pending_keys(keys: usize) {
    Counter::SpillPeakPendingKeys
        .cell()
        .fetch_max(keys as u64, Ordering::Relaxed);
}

pub(crate) fn record_run(level: u32, bytes: u64) {
    add(Counter::SpillRuns, 1);
    if level > 0 {
        add(Counter::SpillMerges, 1);
    }
    Counter::SpillRunBytes
        .cell()
        .fetch_add(bytes, Ordering::Relaxed);
}
