//! Security headers applied to every HTTP response.
//!
//! CSP directives that relax `'self'`:
//! - `script-src 'self' 'wasm-unsafe-eval'` — required under CSP 3 for the
//!   WebAssembly tree-sitter lingrep patterns grammar; scripts are self-hosted.
//! - `style-src 'self' 'unsafe-inline'` — required for data-driven
//!   `grid-column` inline styles emitted by capture-lane grids in `macros.html`.
//! - `img-src 'self' data:` — required for the `data:` URL favicon.

use axum::{extract::Request, http::HeaderValue, middleware::Next, response::Response};

const CSP: &str = concat!(
    "default-src 'self'; ",
    "script-src 'self' 'wasm-unsafe-eval'; ",
    "style-src 'self' 'unsafe-inline'; ",
    "img-src 'self' data:; ",
    "connect-src 'self'; ",
    "font-src 'self'; ",
    "object-src 'none'; ",
    "base-uri 'none'; ",
    "form-action 'self'; ",
    "frame-ancestors 'none'"
);

/// Denies unused browser APIs.
const PERMISSIONS_POLICY: &str = "geolocation=(), camera=(), microphone=(), payment=()";

pub async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        axum::http::header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        axum::http::header::HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static(PERMISSIONS_POLICY),
    );
    headers.insert(
        axum::http::header::HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    response
}
