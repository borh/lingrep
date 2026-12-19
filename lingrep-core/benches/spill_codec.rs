// Exempt test/bench/example code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(
    clippy::string_slice,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::todo,
    clippy::unimplemented,
    clippy::unreachable,
    clippy::exit,
    clippy::unchecked_time_subtraction,
    clippy::unwrap_used
)]
//! Benchmarks for spill-run writes, multi-level compaction, finalization, and
//! full decoding of the merged run.
//!
//! Small pending limits force level-0 flushes that small end-to-end fixtures
//! can bypass by staying below the default spill thresholds.

#[cfg(not(target_env = "msvc"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use lingrep_core::spill::{SortedRunCounts, SpillPolicy, TempBudget};

fn forced_policy() -> SpillPolicy {
    SpillPolicy {
        max_pending_bytes: 64 * 1024,
        max_pending_keys: 512,
        merge_fan_in: 4,
    }
}

/// Models `ling` summary keys with shared sorted prefixes.
fn string_keys(criterion: &mut Criterion) {
    criterion.bench_function("spill_string_multilevel_finalize_visit", |bencher| {
        bencher.iter(|| {
            let budget = Arc::new(TempBudget::new(u64::MAX));
            let mut counts =
                SortedRunCounts::<String>::with_policy(forced_policy(), budget).unwrap();
            for index in 0..40_000u32 {
                counts
                    .add(
                        format!("名詞/普通名詞/一般/*/*/*/コテン/古典/{:08}", index % 30_000),
                        1,
                    )
                    .unwrap();
            }
            let mut visited = 0usize;
            counts
                .visit_sorted::<std::io::Error>(|_key, count| {
                    visited += 1;
                    black_box(count);
                    Ok(())
                })
                .unwrap();
            black_box(visited)
        })
    });
}

fn integer_keys(criterion: &mut Criterion) {
    criterion.bench_function("spill_u64_multilevel_finalize_visit", |bencher| {
        bencher.iter(|| {
            let budget = Arc::new(TempBudget::new(u64::MAX));
            let mut counts = SortedRunCounts::<u64>::with_policy(forced_policy(), budget).unwrap();
            for index in 0..40_000u64 {
                counts.add(index % 30_000, 1).unwrap();
            }
            let mut visited = 0usize;
            counts
                .visit_sorted::<std::io::Error>(|_key, count| {
                    visited += 1;
                    black_box(count);
                    Ok(())
                })
                .unwrap();
            black_box(visited)
        })
    });
}

criterion_group!(benches, string_keys, integer_keys);
criterion_main!(benches);
