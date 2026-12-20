#![allow(clippy::unwrap_used)]
//! Integration test for corruption teardown in the `inspect` HTTP handler.

use crate::v6_support::RevisionTestExt;
use std::sync::Arc;
use std::time::Duration;

use axum::{Router, body::Body, http::Request, http::StatusCode};
use http_body_util::BodyExt;
use lingrep_core::token_match::TokenInfo;
use lingrep_web::corpus_runtime::{CacheFailureCategory, CacheReadiness, CorpusRuntime};
use lingrep_web::revision::{RevisionId, WorkbenchId};
use lingrep_web::state::RequestStore;
use tower::ServiceExt;

use crate::v6_support::runtime_fixture;

struct Fixture {
    _directory: tempfile::TempDir,
    runtime: Arc<CorpusRuntime>,
    app: Router,
    cache_path: std::path::PathBuf,
}

impl Fixture {
    async fn build() -> Self {
        let (fixture, runtime) = runtime_fixture(
            "handler",
            vec![vec![
                TokenInfo::default().with_orth("を"),
                TokenInfo::default().with_orth("食べる").with_pos("VERB"),
            ]],
        );
        let cache_path = fixture.path.join("tokens.v1.zst");
        let store =
            RequestStore::with_runtime(crate::v6_support::runtime_config(10), Arc::clone(&runtime));
        let workbench = WorkbenchId::new("wb");
        let slot = store
            .corpora
            .resolve(None)
            .expect("a validated configuration declares a default corpus");
        assert_eq!(
            store
                .coordinators
                .accept_next_revision(workbench.clone(), slot, "eating := [text=食べる].".into())
                .await,
            RevisionId(1),
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if store
                    .coordinators
                    .snapshot(&workbench)
                    .await
                    .and_then(|view| view.state.displayed_snapshot().map(|item| item.revision))
                    == Some(RevisionId(1))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let app = Router::new()
            .merge(lingrep_web::handlers::inspect::routes())
            .with_state(store);
        Self {
            _directory: fixture.directory,
            runtime,
            app,
            cache_path,
        }
    }

    fn corrupt_cache(&self) {
        crate::v6_support::corrupt_first_token_block(&self.cache_path);
    }

    async fn get(&self, path: &str) -> (StatusCode, String) {
        let response = self
            .app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = String::from_utf8(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        (status, body)
    }
}

#[tokio::test]
async fn inspect_handler_drives_failed_corruption_and_returns_500() {
    let fixture = Fixture::build().await;
    let mut readiness = fixture.runtime.readiness();
    assert!(
        matches!(*readiness.borrow_and_update(), CacheReadiness::Ready { .. }),
        "corpus starts ready before corruption"
    );

    fixture.corrupt_cache();

    let (status, body) = fixture.get("/inspect/wb/1/0/0/1").await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        body.contains(
            "The corpus data is damaged. This corpus is unavailable until the server is restarted."
        ),
        "{body}"
    );

    assert!(readiness.has_changed().unwrap());
    assert_eq!(
        *readiness.borrow_and_update(),
        CacheReadiness::Failed {
            category: CacheFailureCategory::Corruption
        }
    );
    assert!(fixture.runtime.ready().await.is_none());
}
