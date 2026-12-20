//! Serves startup-discovered lingrep patterns catalogs at `/catalogs/{*rest}`.
//!
//! Requests are resolved strictly by exact lookup against `CatalogIndex` after
//! axum's `Path<String>` percent-decoding (`catalog_index_test.rs`), so no
//! client-supplied string reaches the filesystem and unknown keys return 404.

use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};

use crate::state::RequestStore;

const CATALOG_CONTENT_TYPE: &str = "text/plain; charset=utf-8";

/// Registers `/catalogs/{*rest}`, resolving each request against `RequestStore::catalogs`.
pub fn routes() -> Router<RequestStore> {
    Router::new().route("/catalogs/{*rest}", get(serve_catalog))
}

async fn serve_catalog(State(store): State<RequestStore>, Path(rest): Path<String>) -> Response {
    match store.catalogs.get(&rest) {
        Some(source) => plain_text(source),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn plain_text(source: &str) -> Response<Body> {
    let mut response = Response::new(Body::from(source.to_owned()));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(CATALOG_CONTENT_TYPE),
    );
    response
}
