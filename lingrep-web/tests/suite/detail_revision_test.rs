#![allow(clippy::unwrap_used)]
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use lingrep_core::token_match::TokenInfo;
use lingrep_web::revision::{RevisionId, WorkbenchId};
use lingrep_web::state::RequestStore;
use tower::ServiceExt;

use crate::v6_support::runtime_fixture;

async fn body_string(response: axum::response::Response) -> String {
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

async fn complete(store: &RequestStore, workbench: &WorkbenchId, source: &str) -> RevisionId {
    run(store, workbench, source, false).await
}

async fn run(
    store: &RequestStore,
    workbench: &WorkbenchId,
    source: &str,
    indexed: bool,
) -> RevisionId {
    let slot = store
        .corpora
        .resolve(None)
        .expect("a validated configuration declares a default corpus");
    let revision = store
        .coordinators
        .accept_revision(
            workbench.clone(),
            slot,
            lingrep_web::coordinator::RevisionRequest {
                source: source.into(),
                index_results: indexed,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if store
                .coordinators
                .snapshot(workbench)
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
    revision
}

#[tokio::test]
async fn stale_detail_revision_never_reinterprets_pattern_key() {
    let (_fixture, runtime) = runtime_fixture(
        "detail-revision",
        vec![vec![
            TokenInfo::default().with_orth("食べる").with_pos("VERB"),
        ]],
    );
    let ready = runtime.ready().await.unwrap();
    let store = RequestStore::with_runtime(crate::v6_support::runtime_config(10), runtime);
    let workbench = WorkbenchId::new("detail-revision");
    let first = complete(&store, &workbench, "old := [text=食べる].").await;
    complete(&store, &workbench, "new := [upos=VERB].").await;
    let before = ready.decoded_block_count();
    let app = Router::new()
        .merge(lingrep_web::handlers::pattern_detail::routes())
        .with_state(store);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/pattern-detail/{}/{}/0",
                    workbench.as_str(),
                    first.0
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    let html = String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(html.contains("Newer results are available"), "{html}");
    let stale = app
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/hit-detail/{}/{}/0/0",
                    workbench.as_str(),
                    first.0
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stale.status(), axum::http::StatusCode::CONFLICT);
    assert!(!body_string(stale).await.contains("data-route-node"));
    assert_eq!(ready.decoded_block_count(), before);
}

/// Builds a store backed by a corpus with three one-token sentences whose
/// orths differ but which all carry `pos: Some("VERB")`, so a pattern like
/// `[upos=VERB]` yields three distinct surface forms. The returned `TempDir`
/// must be kept alive by the caller because the artifact is memory mapped.
async fn store_with_three_distinct_verbs(max_kwic: usize) -> (RequestStore, tempfile::TempDir) {
    let (fixture, runtime) = runtime_fixture(
        "surface-cap",
        vec![
            vec![TokenInfo::default().with_orth("食べる").with_pos("VERB")],
            vec![TokenInfo::default().with_orth("飲む").with_pos("VERB")],
            vec![TokenInfo::default().with_orth("歩く").with_pos("VERB")],
        ],
    );
    (store_over(runtime, max_kwic), fixture.directory)
}

fn store_over(
    runtime: std::sync::Arc<lingrep_web::corpus_runtime::CorpusRuntime>,
    max_kwic: usize,
) -> RequestStore {
    RequestStore::with_runtime(crate::v6_support::runtime_config(max_kwic), runtime)
}

async fn get(app: &Router, uri: String) -> String {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    body_string(response).await
}

#[tokio::test]
async fn corpus_text_is_marked_with_the_language_its_analysis_records() {
    let japanese = store_with_three_distinct_verbs(1000).await;
    let (fixture, runtime) = crate::v6_support::runtime_fixture_in_language(
        "english",
        "en",
        vec![vec![
            TokenInfo::default().with_orth("walks").with_pos("VERB"),
        ]],
    );
    let english = (store_over(runtime, 1000), fixture.directory);
    for ((store, _directory), lang) in [(japanese, "ja"), (english, "en")] {
        let workbench = WorkbenchId::new("corpus-language");
        let revision = complete(&store, &workbench, "v := [upos=VERB].").await;
        let app = Router::new()
            .nest("/api", lingrep_web::handlers::pattern_detail::routes())
            .with_state(store);
        let address = format!("{}/{}/0", workbench.as_str(), revision.0);
        let detail = get(&app, format!("/api/pattern-detail/{address}")).await;
        let hit = get(&app, format!("/api/hit-detail/{address}/0")).await;
        assert!(detail.contains(&format!(r#"data-expandable-text lang="{lang}""#)));
        assert!(detail.contains(&format!(r#"aria-pressed="false"><span lang="{lang}">"#)));
        assert!(hit.contains(&format!(r#"kwic-token-match" lang="{lang}""#)));
        let other = if lang == "ja" { "en" } else { "ja" };
        for html in [detail, hit] {
            assert!(!html.contains(&format!(r#"lang="{other}""#)), "{html}");
        }
    }
}

#[tokio::test]
async fn pattern_detail_projects_one_ordered_sample_for_distribution_and_kwic() {
    let (store, _directory) = store_with_three_distinct_verbs(1000).await;
    let workbench = WorkbenchId::new("pattern-detail");
    let revision = complete(&store, &workbench, "v := [upos=VERB].").await;
    let app = lingrep_web::handlers::pattern_detail::routes().with_state(store);
    let response = app
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/pattern-detail/{}/{}/0",
                    workbench.as_str(),
                    revision.0
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = body_string(response).await;
    assert!(body.contains("3 corpus matches"));
    assert_eq!(body.matches("class=\"kwic-row\"").count(), 3);
    // The wired path cross-tabulates, so the variation list reports the corpus
    // rather than the retained sample.
    assert!(body.contains("Surface variations \u{2014} corpus"));
    assert!(!body.contains("Surface variations in retained sample"));
    assert!(
        body.contains("role=\"columnheader\" scope=\"col\" data-i18n=\"detail.col_index\">#</th>")
    );
    assert!(body.contains("scope=\"col\" data-i18n=\"detail.col_sentence\">Sentence</th>"));
    assert_eq!(body.matches("class=\"kwic-sentence-cell\"").count(), 3);
    assert_eq!(body.matches("class=\"kwic-sentence\"").count(), 3);
    assert!(body.contains("data-expandable-text"));
    assert!(body.contains("data-expand-sentence"));
    assert!(body.contains("hx-trigger=\"hit-select\""));
    assert!(body.contains("hx-target=\"#inspector-body\""));
    assert!(body.contains("hx-sync=\"#inspector-body:replace\""));
    assert!(!body.contains("<th>Left context</th>"));
    assert!(!body.contains("<th>Right context</th>"));
    assert!(body.contains("data-hit-grid data-kwic-pagination"));
    // One pager, living in the sticky pane header above the KWIC table.
    assert_eq!(body.matches("data-kwic-pager").count(), 1);
    assert_eq!(body.matches("data-page-previous").count(), 1);
    assert_eq!(body.matches("data-page-next").count(), 1);
    assert_eq!(body.matches("data-page-size").count(), 1);
    assert!(body.contains("class=\"kwic-pane-header\""));
    // The concordance is its own view, and the default one: the charts used
    // to stack above it and push the first hit off the fold.
    assert!(body.contains("data-detail-view=\"concordance\""));
    assert!(!body.contains("distribution-band"));
    assert!(body.contains("data-pattern-id=\""));
    for size in [50, 100, 250, 500, 1000] {
        assert_eq!(body.matches(&format!(r#"value="{size}""#)).count(), 1);
    }
}

#[tokio::test]
async fn row_ordinal_round_trips_to_the_same_retained_reference() {
    let (store, _directory) = store_with_three_distinct_verbs(1000).await;
    let workbench = WorkbenchId::new("ordinal-round-trip");
    let revision = complete(&store, &workbench, "v := [upos=VERB].").await;
    let app = Router::new()
        .nest("/api", lingrep_web::handlers::pattern_detail::routes())
        .with_state(store);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/hit-detail/{}/{}/0/0",
                    workbench.as_str(),
                    revision.0
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert!(body_string(response).await.contains("食べる"));
}

#[tokio::test]
async fn concordance_pages_filter_before_slicing_and_keep_revision_ordinals() {
    let (fixture, runtime) = runtime_fixture(
        "paged",
        (0..205)
            .map(|i| {
                vec![
                    TokenInfo::default()
                        .with_orth(if i == 204 {
                            "猫末"
                        } else if i % 2 == 0 {
                            "猫"
                        } else {
                            "犬"
                        })
                        .with_pos("NOUN"),
                ]
            })
            .collect(),
    );
    let store = store_over(runtime, 2);
    let id = WorkbenchId::new("pages");
    let rev = run(&store, &id, "n := [upos=NOUN].", true).await;
    let app = lingrep_web::handlers::pattern_detail::routes().with_state(store.clone());
    let path = format!("/pattern-detail/pages/{}/0", rev.0);
    let page = |query: &'static str| {
        app.clone().oneshot(
            Request::post(&path)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(Body::from(query))
                .unwrap(),
        )
    };
    let first = get(&app, path.clone()).await;
    assert_eq!(first.matches("class=\"kwic-row\"").count(), 100);
    assert!(first.contains("data-retained-count=\"205\""));
    let hit = get(&app, format!("/hit-detail/pages/{}/0/204", rev.0)).await;
    assert!(hit.contains("猫"));
    assert!(first.contains("data-download-kwic"));
    let download = async |query| {
        let response = page(query).await.unwrap();
        assert_eq!(
            response.headers()["content-type"],
            "application/x-ndjson; charset=utf-8"
        );
        assert!(
            response.headers()["content-disposition"]
                .to_str()
                .unwrap()
                .contains("attachment")
        );
        body_string(response)
            .await
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let late = download("download=true&q=%E6%9C%AB").await;
    assert_eq!(late.len(), 1);
    assert_eq!(late[0]["pattern_ordinal"], 204);
    assert_eq!(late[0]["match"], "猫末");
    assert_eq!(late[0]["reference"]["sentence_index"], 204);
    let tied =
        download("download=true&q=%E7%8A%AC&sort=match&descending=true&page=1&size=50").await;
    assert_eq!(
        tied.iter()
            .map(|row| row["pattern_ordinal"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        (1..205).step_by(2).collect::<Vec<_>>()
    );
    let all = download("download=true").await;
    assert_eq!(all.len(), 205);
    assert_eq!(all[204], late[0]);
    let last = body_string(page("page=2&size=100").await.unwrap()).await;
    assert_eq!(last.matches("class=\"kwic-row\"").count(), 5);
    assert!(last.contains("data-hit-ordinal=\"204\""));
    let sorted = body_string(page("page=0&size=50&sort=match").await.unwrap()).await;
    assert!(sorted.contains("data-total=\"205\""));
    assert_eq!(sorted.matches("class=\"kwic-row\"").count(), 50);
    let filtered = body_string(
        page("page=1&size=100&q=%E7%8C%AB&descending=true")
            .await
            .unwrap(),
    )
    .await;
    assert!(filtered.contains("data-total=\"103\""));
    assert_eq!(filtered.matches("class=\"kwic-row\"").count(), 3);
    assert!(
        filtered.find("data-hit-ordinal=\"4\"").unwrap()
            < filtered.find("data-hit-ordinal=\"0\"").unwrap()
    );
    assert!(
        page("page=0&size=10000")
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    complete(&store, &id, "next := [].").await;
    assert_eq!(
        page("page=1&size=100").await.unwrap().status(),
        axum::http::StatusCode::CONFLICT
    );
    drop(fixture);
}
