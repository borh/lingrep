//! Benchmarks [`resolve_scope`] over a synthetic fixture sized to the acceptance artifact's
//! document and sentence totals.
//!
//! Each case passes only the region spans for labels referenced by its clause, matching
//! `resolve_prepared_scope`. Performance bars live in `docs/PERFORMANCE_REQUIREMENTS.md`.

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

#[cfg(not(target_env = "msvc"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

use criterion::{Criterion, criterion_group, criterion_main};
use lingrep_core::corpus::DocumentId;
use lingrep_core::scope::ScopeClause;
use lingrep_corpus::resolve_scope;
use lingrep_corpus::{DocumentMetadataRow, RegionSpanRow};
use std::hint::black_box;

/// Documents in the acceptance artifact.
const DOCUMENTS: u64 = 1_534;
/// Sentences in the acceptance artifact.
const SENTENCES: u64 = 355_824;

/// One label's measured span count and sentence coverage.
const METHODS: (&str, u64, u64) = ("methods", 1_162, 59_482);
const RESULTS: (&str, u64, u64) = ("results", 1_569, 149_117);

/// Deterministic PRNG step for reproducible fixtures.
fn next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state >> 33
}

/// Sentence counts summing to exactly [`SENTENCES`] over [`DOCUMENTS`].
fn sentence_counts() -> Vec<u64> {
    let mut state = 0x5eed_1234_5678_9abc_u64;
    let mut counts: Vec<u64> = (0..DOCUMENTS)
        .map(|_| 12 + next(&mut state) % 1_466)
        .collect();
    let raw: u64 = counts.iter().sum();
    for count in &mut counts {
        *count = (*count * SENTENCES / raw).max(12);
    }
    let mut residual = SENTENCES - counts.iter().sum::<u64>();
    let documents = counts.len();
    let mut index = 0;
    while residual > 0 {
        counts[index % documents] += 1;
        residual -= 1;
        index += 1;
    }
    counts
}

/// Synthetic frontmatter matching the acceptance artifact's shape (~236 bytes, ten keys);
/// `year` spans 1995..=2024 so `year >= 2010` admits half the documents.
fn metadata_json(index: u64) -> String {
    let year = 1_995 + index % 30;
    format!(
        r#"{{"author":"著者{index}","basename":"{index:05}","corpus":"人文社会学論文","journal_name":"村落社会研究ジャーナル","keywords":["農学・食品科学","人類学・史学・地理学","経済学・経営学","社会学"],"number":"2","permission":false,"subject_area":"社会学","title":"標題","volume":"19","year":"{year}"}}"#
    )
}

fn rows() -> Vec<DocumentMetadataRow> {
    let mut first_sentence = 0;
    sentence_counts()
        .into_iter()
        .enumerate()
        .map(|(index, sentence_count)| {
            let index = index as u64;
            let row = DocumentMetadataRow {
                document_id: DocumentId::new(index),
                first_sentence,
                sentence_count,
                metadata_json: Some(metadata_json(index)),
            };
            first_sentence += sentence_count;
            row
        })
        .collect()
}

/// Generates `count` non-overlapping spans totaling `coverage` sentences, spaced evenly across [`SENTENCES`].
fn spans((label, count, coverage): (&str, u64, u64)) -> Vec<RegionSpanRow> {
    let stride = SENTENCES / count;
    let length = (coverage / count).clamp(1, stride);
    (0..count)
        .map(|index| {
            let first_sentence = index * stride;
            RegionSpanRow {
                label: label.to_owned(),
                first_sentence,
                end_sentence: first_sentence + length,
            }
        })
        .collect()
}

fn bench(criterion: &mut Criterion) {
    let rows = rows();
    let methods = spans(METHODS);
    let mut union = spans(METHODS);
    union.extend(spans(RESULTS));

    let mut group = criterion.benchmark_group("scope_resolution");
    group.sample_size(20);

    let mut case = |name: &str, clause: &str, spans: &[RegionSpanRow], admitted: u64| {
        let parsed = ScopeClause::parse(clause).unwrap();
        let resolved = resolve_scope(
            &parsed,
            rows.iter().cloned().map(Ok),
            spans,
            std::iter::empty(),
        )
        .unwrap();
        assert_eq!(
            resolved.sentences.admitted, admitted,
            "{name}: expected {admitted} admitted sentences, got {}",
            resolved.sentences.admitted
        );
        assert_eq!(resolved.sentences.total().unwrap(), SENTENCES);
        group.bench_function(name, |bencher| {
            bencher.iter(|| {
                resolve_scope(
                    black_box(&parsed),
                    black_box(&rows).iter().cloned().map(Ok),
                    black_box(spans),
                    std::iter::empty(),
                )
            });
        });
    };

    case("document_grain", "@document.year >= 2010", &[], 179_996);
    case("section_absent_label", "@section = absent_label", &[], 0);
    case("section_methods", "@section = methods", &methods, 59_262);
    case(
        "section_union_and_metadata",
        "@section in {methods, results} & @document.year >= 2010",
        &union,
        92_590,
    );

    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
