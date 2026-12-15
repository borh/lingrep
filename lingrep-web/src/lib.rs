pub mod catalog_index;
pub mod cli;
pub mod compound_chains;
mod conllu_fields;
pub mod coordinator;
pub mod corpus_context;
pub mod corpus_runtime;
pub mod corpus_set;
mod derived_patterns;
#[cfg(any(test, feature = "testing"))]
pub use derived_patterns::held_chains;
mod document_label;
pub mod document_reach;
pub mod document_reader;
mod export;
pub mod frequency;
pub mod graph_binding_view;
pub mod handlers;
pub mod inspection;
mod ling_invocation;
pub mod metadata_labels;
mod occurrence;
pub mod page_projection;
pub mod pattern_catalog;
pub mod pattern_detail;
pub mod patterns;
pub mod permalink;
pub mod provenance_view;
mod published_overlaps;
mod question_assets;
mod question_corpus;
mod question_runs;
mod reading;
pub mod result_index;
pub mod revision;
pub mod revision_status;
pub mod sample;
mod sample_analyzer;
mod sample_view;
pub mod section_analysis;
pub mod section_comparison;
pub mod section_contrast;
mod section_correspondence;
pub mod section_dendrogram;
pub mod section_tally;
pub mod security_headers;
pub mod serve;
pub mod server_context;
pub mod snapshot;
pub mod snapshot_sink;
pub mod state;
pub mod templates;

pub use cli::{Args, BasePath};
pub use state::{Config, RequestStore};

use axum::{
    Router,
    extract::{DefaultBodyLimit, RawQuery},
    middleware,
    response::Redirect,
    routing::get,
};
use tower_http::compression::CompressionLayer;

// Transport ceiling for /api request bodies. Sized above the 1 MiB pattern cap
// plus URL-encoding overhead (up to ~3x for multibyte lingrep patterns) so a pattern the
// compiler would accept is never rejected at the transport layer first. lingrep-web
// defaults to a loopback bind (see `lingrep-web --host`); a non-loopback bind is
// opt-in and assumes a reverse proxy terminates TLS and enforces access
// control upstream, so the transport ceiling is not the only line of defense.
const MAX_API_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Builds the production HTTP surface. Keeping the complete layer composition
/// here lets integration tests exercise security boundaries exactly as served.
pub fn app_router(store: RequestStore) -> Router {
    routes(store).layer(middleware::from_fn(security_headers::security_headers))
}

fn routes(store: RequestStore) -> Router {
    Router::new()
        .merge(handlers::index::routes())
        .merge(handlers::help::routes())
        .merge(handlers::sample::page_routes())
        .merge(handlers::frequency::page_routes())
        .merge(handlers::compare::page_routes())
        .merge(handlers::neighbors::page_routes())
        .nest(
            "/assets/questions",
            question_assets::routes().layer(CompressionLayer::new()),
        )
        .nest(
            "/assets/editor",
            handlers::editor_assets::routes().layer(CompressionLayer::new()),
        )
        .nest(
            "/assets",
            handlers::results_assets::routes().layer(CompressionLayer::new()),
        )
        .nest(
            "/api",
            Router::<RequestStore>::new()
                .nest(
                    "/questions",
                    Router::<RequestStore>::new()
                        .merge(question_corpus::routes())
                        .merge(question_runs::routes()),
                )
                .merge(handlers::search::routes())
                .merge(handlers::corpus_context::routes())
                .nest("/pattern", handlers::pattern_editor::routes())
                .merge(handlers::stream::routes())
                .merge(handlers::section_analysis::routes())
                .merge(handlers::inspect::routes())
                .merge(handlers::exploration::routes().layer(CompressionLayer::new()))
                // A concordance repeats one row of markup per retained hit.
                .merge(handlers::pattern_detail::routes().layer(CompressionLayer::new()))
                // A sample result repeats one inspection fragment per token.
                .merge(handlers::sample::routes().layer(CompressionLayer::new()))
                .merge(handlers::export::routes())
                .merge(handlers::permalink::routes())
                .merge(handlers::catalogs::routes())
                .merge(handlers::frequency::routes())
                .merge(handlers::compare::routes())
                .layer(DefaultBodyLimit::max(MAX_API_BODY_BYTES)),
        )
        .with_state(store)
}

/// Serves routes under `base_path`, returns 404 outside it, and redirects a bare non-root prefix to its trailing-slash start page.
pub fn app_router_at(store: RequestStore, base_path: &BasePath) -> Router {
    if base_path.is_root() {
        return app_router(store);
    }
    let mount = base_path.as_str();
    let last_segment = mount.rsplit('/').next().unwrap_or_default().to_owned();
    let redirect = move |RawQuery(query): RawQuery| async move {
        let target = match query {
            Some(query) => format!("./{last_segment}/?{query}"),
            None => format!("./{last_segment}/"),
        };
        Redirect::permanent(&target)
    };
    Router::new()
        .route(mount, get(redirect))
        .nest(&format!("{mount}/"), routes(store))
        .layer(middleware::from_fn(security_headers::security_headers))
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{BasePath, RequestStore, app_router_at};

    #[tokio::test]
    async fn mounted_router_serves_assets_only_under_its_base_path() {
        let base_path = BasePath::parse("/temp-lingrep-web-proxy").expect("valid mount path");
        let app = app_router_at(RequestStore::default(), &base_path);

        let mounted = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/temp-lingrep-web-proxy/assets/app.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mounted.status(), StatusCode::OK);

        let root = app
            .oneshot(
                Request::builder()
                    .uri("/assets/app.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(root.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn mounted_router_serves_the_start_page_at_the_trailing_slash_form() {
        let base_path = BasePath::parse("/research/lingrep-web").expect("valid mount path");
        let app = app_router_at(RequestStore::default(), &base_path);
        let get = |uri: &str| {
            app.clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        };

        let page = get("/research/lingrep-web/").await.unwrap();
        assert_eq!(page.status(), StatusCode::OK);

        let bare = get("/research/lingrep-web?v=1&q=x").await.unwrap();
        assert_eq!(bare.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(
            bare.headers()[axum::http::header::LOCATION],
            "./lingrep-web/?v=1&q=x"
        );
        let bare = get("/research/lingrep-web").await.unwrap();
        assert_eq!(
            bare.headers()[axum::http::header::LOCATION],
            "./lingrep-web/"
        );
    }

    #[tokio::test]
    async fn the_redirect_location_is_a_path_when_the_last_segment_contains_a_colon() {
        let base_path = BasePath::parse("/x/a:b").expect("valid mount path");
        let app = app_router_at(RequestStore::default(), &base_path);
        let bare = app
            .oneshot(
                Request::builder()
                    .uri("/x/a:b")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bare.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(bare.headers()[axum::http::header::LOCATION], "./a:b/");
    }

    #[tokio::test]
    async fn mounted_router_responses_outside_the_application_carry_security_headers() {
        let base_path = BasePath::parse("/mounted").expect("valid mount path");
        let app = app_router_at(RequestStore::default(), &base_path);
        for (uri, status) in [
            ("/mounted", StatusCode::PERMANENT_REDIRECT),
            ("/elsewhere", StatusCode::NOT_FOUND),
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), status, "{uri}");
            assert_eq!(
                response.headers()["x-content-type-options"],
                "nosniff",
                "{uri}"
            );
        }
    }
}

pub mod search_scope;
