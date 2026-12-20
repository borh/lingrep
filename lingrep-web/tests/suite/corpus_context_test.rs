#![allow(clippy::unwrap_used)]
use axum::body::Body;
use axum::http::{Request, StatusCode};
use lingrep_web::corpus_set::CorpusName;
use lingrep_web::{Config, RequestStore, app_router, state::DetailLimits};
use tower::ServiceExt;

fn display_name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "corpus".to_string())
}

fn store_with_corpus_path(path: &str) -> RequestStore {
    RequestStore::new(Config {
        dict_path: Some("/nonexistent/dict".into()),
        corpora: vec![(
            CorpusName::default_key(),
            path.into(),
            display_name_of(path),
        )],
        input_format: None,
        markdown: lingrep_core::corpus::MarkdownReaderConfig::new(
            lingrep_core::corpus::SectionPolicy::default(),
        ),
        max_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
        detail_limits: DetailLimits { max_kwic: 100 },
    })
}

async fn body_string(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn workbench_shows_preparation_with_the_corpus_stem_and_no_full_path() {
    let app = app_router(store_with_corpus_path("/private/data/secret-corpus.jsonl"));
    let response = app
        .oneshot(Request::get("/workbench").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_string(response).await;
    assert!(html.contains("class=\"corpus-context\""));
    assert!(
        html.contains(
            r#"<span data-i18n="corpus.label">Corpus:</span> <span>secret-corpus</span>"#
        )
    );
    assert!(html.contains("Corpus is preparing"));
    assert!(!html.contains("/private/data/"));
    assert!(!html.contains("secret-corpus.jsonl"));
}

#[tokio::test]
async fn corpus_context_partial_route_serves_the_strip() {
    let app = app_router(store_with_corpus_path("/x/demo-corpus.jsonl"));
    let response = app
        .oneshot(
            Request::get("/api/corpus-context")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .map(|v| v.to_str().unwrap()),
        Some("no-store"),
        "the changing partial must not be cached"
    );
    let html = body_string(response).await;
    assert!(html.contains("class=\"corpus-context\""));
    assert!(html.contains("demo-corpus"));
    assert!(html.contains("hx-get=\"api/corpus-context?k=default\""));
}

#[tokio::test]
async fn context_poll_uses_requested_key_and_rejects_undeclared_key() {
    let app = app_router(store_with_corpus_path("/x/demo-corpus.jsonl"));
    let response = app
        .oneshot(
            Request::get("/api/corpus-context?k=no-such-corpus")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_string(response).await;
    assert!(html.contains("Corpus unavailable."));
    assert!(!html.contains("demo-corpus"));
    assert!(!html.contains("hx-get"));
}
