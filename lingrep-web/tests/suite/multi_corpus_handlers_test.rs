#![allow(clippy::unwrap_used)]
//! Integration tests verifying that workbench-scoped handlers resolve and
//! isolate each workbench's bound corpus.

use crate::v6_support::RevisionTestExt;
use std::collections::HashMap;
use std::io::Cursor;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::{body::Body, http::Request, http::StatusCode, response::Response};
use calamine::{Reader, Xlsx};
use http_body_util::BodyExt;
use indexmap::IndexMap;
use lingrep_core::token_match::TokenInfo;
use lingrep_web::corpus_runtime::{CacheReadiness, CorpusRuntime};
use lingrep_web::corpus_set::{CorpusName, CorpusSet, CorpusSlot};
use lingrep_web::revision::{RevisionId, WorkbenchId};
use lingrep_web::server_context::ServerContext;
use lingrep_web::state::{Config, DetailLimits, RequestStore};
use tower::ServiceExt;

use crate::v6_support::{ArtifactFixture, ready_fixture};

fn marker(key: &str) -> &'static str {
    match key {
        "a" => "甲",
        _ => "乙",
    }
}

struct TwoCorpusServer {
    _fixtures: Vec<ArtifactFixture>,
    store: RequestStore,
    cache_paths: HashMap<&'static str, PathBuf>,
}

async fn two_corpus_server() -> TwoCorpusServer {
    let context = Arc::new(ServerContext::new("/tmp/dict").unwrap());
    let mut fixtures = Vec::new();
    let mut cache_paths = HashMap::new();
    let mut slots = IndexMap::new();
    let mut declared = Vec::new();

    for (key, orth) in [("a", "A"), ("b", "B")] {
        let name = if key == "a" {
            CorpusName::default_key()
        } else {
            CorpusName::parse_declared(key).unwrap()
        };
        let (fixture, ready) = ready_fixture(
            &format!("/private/corpus-{key}.lingcorpus"),
            vec![vec![
                TokenInfo::default().with_orth(marker(key)).with_pos("NOUN"),
                TokenInfo::default().with_orth(orth).with_pos("NOUN"),
            ]],
        );
        cache_paths.insert(key, fixture.path.join("tokens.v1.zst"));
        declared.push((name.clone(), fixture.path.clone(), format!("corpus-{key}")));
        let runtime = Arc::new(CorpusRuntime::from_ready(
            ready.identity,
            Arc::into_inner(ready.artifact).expect("fixture has one artifact owner"),
            Arc::clone(&context),
        ));
        slots.insert(
            name.clone(),
            CorpusSlot::new(name, runtime, format!("corpus-{key}")),
        );
        fixtures.push(fixture);
    }

    let store = RequestStore::with_corpus_set_capacity(
        Config {
            dict_path: Some("/unused/unidic-cwj-202512.dic".into()),
            corpora: declared,
            input_format: None,
            markdown: lingrep_core::corpus::MarkdownReaderConfig::new(
                lingrep_core::corpus::SectionPolicy::default(),
            ),
            max_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
            detail_limits: DetailLimits { max_kwic: 10 },
        },
        context,
        Arc::new(CorpusSet::new(slots)),
        NonZeroUsize::new(8).unwrap(),
    );

    TwoCorpusServer {
        _fixtures: fixtures,
        store,
        cache_paths,
    }
}

fn protocol_key(key: &str) -> &str {
    if key == "a" { CorpusName::DEFAULT } else { key }
}

impl TwoCorpusServer {
    fn runtime(&self, key: &str) -> Arc<CorpusRuntime> {
        Arc::clone(
            &self
                .store
                .corpora
                .resolve(Some(protocol_key(key)))
                .expect("declared corpus")
                .runtime,
        )
    }

    async fn run_query(&self, key: &str, pattern: &str) -> String {
        let workbench = WorkbenchId::new(format!("wb-{key}"));
        let slot = self
            .store
            .corpora
            .resolve(Some(protocol_key(key)))
            .expect("declared corpus");
        let revision = self
            .store
            .coordinators
            .accept_next_revision(workbench.clone(), slot, pattern.into())
            .await;
        assert_eq!(revision, RevisionId(1));
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if self
                    .store
                    .coordinators
                    .snapshot(&workbench)
                    .await
                    .and_then(|view| {
                        view.state
                            .displayed_snapshot()
                            .map(|snapshot| snapshot.revision)
                    })
                    == Some(revision)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        workbench.as_str().to_owned()
    }

    async fn get(&self, path: &str) -> Response {
        lingrep_web::app_router(self.store.clone())
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn post_search(&self, workbench: &str, key: &str, pattern: &str) -> String {
        let body = serde_urlencoded::to_string([("pattern", pattern), ("corpus", key)]).unwrap();
        let response = lingrep_web::app_router(self.store.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/search/{workbench}"))
                    .header(
                        axum::http::header::CONTENT_TYPE,
                        "application/x-www-form-urlencoded",
                    )
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    async fn get_body(&self, path: &str) -> (StatusCode, Vec<u8>) {
        let response = self.get(path).await;
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, bytes)
    }

    async fn detail_html(&self, key: &str) -> (StatusCode, String) {
        let (status, bytes) = self
            .get_body(&format!("/api/pattern-detail/wb-{key}/1/0"))
            .await;
        (status, String::from_utf8(bytes).unwrap())
    }

    async fn export_about(&self, key: &str) -> (StatusCode, Vec<String>) {
        let (status, bytes) = self.get_body(&format!("/api/export/wb-{key}/1")).await;
        let mut workbook = Xlsx::new(Cursor::new(bytes)).unwrap();
        let about = workbook.worksheet_range("About").unwrap();
        let cells = about
            .rows()
            .flat_map(|row| row.iter())
            .map(ToString::to_string)
            .collect();
        (status, cells)
    }

    async fn corrupt_corpus(&self, key: &str) {
        crate::v6_support::corrupt_first_token_block(&self.cache_paths[key]);
    }

    async fn trigger_decode(&self, key: &str) -> StatusCode {
        self.get(&format!("/api/pattern-detail/wb-{key}/1/0"))
            .await
            .status()
    }

    async fn is_failed(&self, key: &str) -> bool {
        let runtime = self.runtime(key);
        let failed = matches!(*runtime.readiness().borrow(), CacheReadiness::Failed { .. });
        failed && runtime.ready().await.is_none()
    }

    async fn is_ready(&self, key: &str) -> bool {
        self.runtime(key).ready().await.is_some()
    }
}

#[tokio::test]
async fn detail_and_export_resolve_the_workbench_s_own_corpus() {
    let harness = two_corpus_server().await;
    harness.run_query("b", "b := [text=B].").await;

    let (status, html) = harness.detail_html("b").await;
    assert_eq!(status, StatusCode::OK, "non-default corpus must not 409");
    assert!(
        html.contains(marker("b")),
        "the detail is projected from corpus b's sentence: {html}"
    );
    assert!(
        !html.contains(marker("a")),
        "no token of the default corpus may appear: {html}"
    );

    let (status, about) = harness.export_about("b").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        about.iter().any(|cell| cell == "corpus-b"),
        "the About sheet names the workbench's own corpus: {about:?}"
    );
    assert!(
        !about.iter().any(|cell| cell == "corpus-a"),
        "the default corpus's display name must not be published: {about:?}"
    );
}

#[tokio::test]
async fn an_undeclared_corpus_key_is_rejected_before_any_workbench_is_admitted() {
    let harness = two_corpus_server().await;
    let workbench = WorkbenchId::new("wb-undeclared");

    let html = harness
        .post_search(workbench.as_str(), "no-such-corpus", "p := [text=A].")
        .await;

    assert!(
        html.contains("data-i18n=\"corpus.unavailable\""),
        "an undeclared key is answered as an unavailable corpus: {html}"
    );
    assert!(
        !html.contains("Server busy"),
        "a lookup miss is not capacity exhaustion: {html}"
    );
    assert!(
        harness
            .store
            .coordinators
            .snapshot(&workbench)
            .await
            .is_none(),
        "an unresolvable key must not admit a workbench against the default corpus"
    );
}

#[tokio::test]
async fn a_bound_workbench_reports_a_corpus_conflict_rather_than_capacity() {
    let harness = two_corpus_server().await;
    harness.run_query("b", "b := [text=B].").await;

    let html = harness
        .post_search("wb-b", CorpusName::DEFAULT, "a := [text=A].")
        .await;

    assert!(
        html.contains("data-i18n=\"corpus.conflict\""),
        "the mismatch is reported as a corpus conflict: {html}"
    );
    assert!(
        !html.contains("Server busy"),
        "a corpus conflict is not capacity exhaustion: {html}"
    );
}

#[tokio::test]
async fn corrupting_one_corpus_leaves_the_others_ready() {
    let harness = two_corpus_server().await;
    harness.run_query("b", "b := [text=B].").await;

    harness.corrupt_corpus("b").await;
    assert_eq!(
        harness.trigger_decode("b").await,
        StatusCode::INTERNAL_SERVER_ERROR,
        "the corrupt decode is reported as a damaged cache"
    );

    assert!(harness.is_failed("b").await, "corpus b must be torn down");
    assert!(harness.is_ready("a").await, "corpus a must be unaffected");
}

#[tokio::test]
async fn the_polled_context_partial_keeps_the_selector_marked_for_the_polled_corpus() {
    let harness = two_corpus_server().await;

    let (status, bytes) = harness.get_body("/api/corpus-context?k=b").await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(bytes).unwrap();

    assert!(html.contains("data-corpus-select"), "{html}");
    assert!(html.contains(r#"value="default""#), "{html}");
    assert!(
        html.contains(r#"value="b" selected"#),
        "the polled corpus is the selected one: {html}"
    );
    assert!(
        !html.contains("/private/corpus-"),
        "the corpus path must never reach the browser: {html}"
    );
    assert!(
        !html.contains("data-corpus-select-status"),
        "the live region must live outside the swapped section: {html}"
    );
}
