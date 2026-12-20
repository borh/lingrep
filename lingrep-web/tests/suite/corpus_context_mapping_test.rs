#![allow(clippy::unwrap_used)]
use crate::support::wait_ready;
use std::fs;
use std::sync::Arc;

use lingrep_core::testing::MiniDictionary;
use lingrep_web::corpus_context::corpus_context_view;
use lingrep_web::corpus_runtime::CorpusRuntime;
use lingrep_web::corpus_set::CorpusName;
use lingrep_web::state::{Config, DetailLimits, RequestStore};
use tempfile::tempdir;

fn display_name_of(path: &std::path::Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "corpus".to_string())
}

#[tokio::test]
async fn corpus_context_view_maps_ready_corpus_to_state_one() {
    let dictionary = MiniDictionary::new();
    let directory = tempdir().unwrap();
    let corpus = directory.path().join("markdown-corpus");
    fs::create_dir(&corpus).unwrap();
    fs::write(
        corpus.join("01.md"),
        concat!(
            "---\ntitle: First paper\nyear: 2013\n---\n# First\n",
            "::: {.b .m .a}\n一。\n:::\n",
            "::: {.b .m .n}\n二。\n:::\n",
            "::: {.b .n}\n三。\n:::\n",
        ),
    )
    .unwrap();

    let context =
        Arc::new(lingrep_web::server_context::ServerContext::new(dictionary.path()).unwrap());
    let runtime = Arc::new(CorpusRuntime::new(context, &corpus).unwrap());
    runtime.start_or_observe().await;
    wait_ready(&runtime).await;

    let store = RequestStore::with_runtime(
        Config {
            dict_path: Some(dictionary.path().to_string_lossy().into_owned()),
            corpora: vec![(
                CorpusName::default_key(),
                corpus.clone(),
                display_name_of(&corpus),
            )],
            input_format: None,
            markdown: lingrep_core::corpus::MarkdownReaderConfig::new(
                lingrep_core::corpus::SectionPolicy::default(),
            ),
            max_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
            detail_limits: DetailLimits { max_kwic: 10 },
        },
        Arc::clone(&runtime),
    );

    let view = corpus_context_view(&store, None).await;

    assert_eq!(view.name, "markdown-corpus");
    assert!(
        !view.name.contains('/'),
        "the displayed name must not carry the corpus path"
    );

    let digest = view
        .identity_digest()
        .expect("state 1 exposes the identity digest");
    assert_eq!(digest.len(), 12);
    assert!(
        digest
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "digest must be lowercase hex, got {digest:?}"
    );

    assert_eq!(view.sentence_count_label(), Some("3"));
    assert_eq!(view.document_count_label(), Some("1"));

    assert!(view.note().is_none(), "state 1 carries no note");
    assert!(!view.is_polling(), "a ready corpus does not poll");

    assert_eq!(
        view.sections()
            .iter()
            .map(|section| (section.label.as_str(), section.count_label.as_str()))
            .collect::<Vec<_>>(),
        [("b", "3"), ("m", "2"), ("n", "2"), ("a", "1")],
        "coverage sorts descending, then labels ascending for ties"
    );
}

#[tokio::test]
async fn corpus_context_counts_admitted_jsonl_documents_not_physical_sources() {
    let dictionary = MiniDictionary::new();
    let directory = tempdir().unwrap();
    let corpus = directory.path().join("records.jsonl");
    fs::write(
        &corpus,
        "{\"sentences\":[\"一。\"]}\n{\"sentences\":[\"二。\"]}\n",
    )
    .unwrap();
    let context =
        Arc::new(lingrep_web::server_context::ServerContext::new(dictionary.path()).unwrap());
    let runtime = Arc::new(CorpusRuntime::new(context, &corpus).unwrap());
    runtime.start_or_observe().await;
    wait_ready(&runtime).await;
    let store = RequestStore::with_runtime(
        Config {
            dict_path: Some(dictionary.path().to_string_lossy().into_owned()),
            corpora: vec![(
                CorpusName::default_key(),
                corpus.clone(),
                display_name_of(&corpus),
            )],
            input_format: None,
            markdown: lingrep_core::corpus::MarkdownReaderConfig::new(
                lingrep_core::corpus::SectionPolicy::default(),
            ),
            max_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
            detail_limits: DetailLimits { max_kwic: 10 },
        },
        runtime,
    );

    let view = corpus_context_view(&store, None).await;

    assert_eq!(view.sentence_count_label(), Some("2"));
    assert_eq!(view.document_count_label(), Some("2"));
}
