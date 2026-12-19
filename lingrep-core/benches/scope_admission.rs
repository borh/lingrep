//! Benchmarks scope conditioning during direct sentence admission.
//!
//! All cases drive `AdmittedCorpus` directly without tokenization.
//! Metadata-only clauses evaluate per document and section clauses evaluate per
//! sentence; performance bars live in `docs/PERFORMANCE_REQUIREMENTS.md`.

#[cfg(not(target_env = "msvc"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

use criterion::{Criterion, criterion_group, criterion_main};
use lingrep_core::corpus::{AdmittedCorpus, AdmittedCorpusEvent, CorpusEvent, metadata_from_json};
use lingrep_core::scope::ScopeClause;
use std::hint::black_box;

const DOCUMENTS: u64 = 100;
const SENTENCES_PER_DOCUMENT: u64 = 100;

/// Builds the fixture so `year >= 2010` admits half of the documents and
/// `@section in {methods, results}` admits every sentence to measure
/// per-sentence evaluation cost without skip savings.
fn corpus_events(labelled: bool) -> Vec<std::io::Result<CorpusEvent>> {
    let mut events = Vec::new();
    for document in 0..DOCUMENTS {
        let year = if document % 2 == 0 { "2013" } else { "2005" };
        events.push(Ok(CorpusEvent::DocumentStart {
            source_name: "bench".to_owned(),
            metadata: metadata_from_json(
                serde_json::json!({"year": year, "subject_area": "社会学"}),
                "bench",
            )
            .expect("bench metadata types"),
        }));
        events.push(Ok(CorpusEvent::ParagraphStart {
            metadata: Box::new([]),
        }));
        for sentence in 0..SENTENCES_PER_DOCUMENT {
            let active_labels: Box<[String]> = if labelled {
                let label = if sentence % 2 == 0 {
                    "methods"
                } else {
                    "results"
                };
                Box::new([label.to_owned()])
            } else {
                Box::new([])
            };
            events.push(Ok(CorpusEvent::Sentence {
                text: format!("これは文{sentence}である"),
                active_labels,
                metadata: Box::new([]),
                words: None,
                document_relations: None,
                enhanced_graph: None,
            }));
        }
        events.push(Ok(CorpusEvent::ParagraphEnd));
        events.push(Ok(CorpusEvent::DocumentEnd));
    }
    events
}

fn drain(corpus: impl Iterator<Item = std::io::Result<AdmittedCorpusEvent>>) -> usize {
    corpus
        .filter(|event| {
            event
                .as_ref()
                .is_ok_and(|event| matches!(event, AdmittedCorpusEvent::Sentence(_)))
        })
        .count()
}

fn admission(criterion: &mut Criterion) {
    let events = corpus_events(true);
    let unlabelled = corpus_events(false);
    let mut group = criterion.benchmark_group("scope_admission");

    // Baseline without sentence labels to separate cloning labels from scope evaluation.
    group.bench_function("unscoped_unlabelled", |bencher| {
        bencher.iter(|| {
            let corpus = AdmittedCorpus::new(unlabelled.iter().map(clone_event));
            black_box(drain(corpus))
        });
    });

    group.bench_function("unscoped", |bencher| {
        bencher.iter(|| {
            let corpus = AdmittedCorpus::new(events.iter().map(clone_event));
            black_box(drain(corpus))
        });
    });

    group.bench_function("scoped_admits_all", |bencher| {
        let clause = ScopeClause::parse("subject_area = 社会学").expect("clause parses");
        bencher.iter(|| {
            let corpus =
                AdmittedCorpus::new(events.iter().map(clone_event)).with_scope(clause.clone());
            black_box(drain(corpus))
        });
    });

    group.bench_function("scoped_admits_half", |bencher| {
        let clause = ScopeClause::parse("year >= 2010").expect("clause parses");
        bencher.iter(|| {
            let corpus =
                AdmittedCorpus::new(events.iter().map(clone_event)).with_scope(clause.clone());
            black_box(drain(corpus))
        });
    });

    group.bench_function("scoped_by_section", |bencher| {
        let clause = ScopeClause::parse("@section in {methods, results}").expect("clause parses");
        bencher.iter(|| {
            let corpus =
                AdmittedCorpus::new(events.iter().map(clone_event)).with_scope(clause.clone());
            black_box(drain(corpus))
        });
    });

    group.finish();
}

/// Each iteration clones a prebuilt fixture event because `AdmittedCorpus`
/// consumes owned events; the four labelled cases incur identical clone cost.
fn clone_event(event: &std::io::Result<CorpusEvent>) -> std::io::Result<CorpusEvent> {
    match event {
        Ok(event) => Ok(event.clone()),
        Err(error) => Err(std::io::Error::new(error.kind(), error.to_string())),
    }
}

criterion_group!(benches, admission);
criterion_main!(benches);
