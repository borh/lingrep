use axum::Router;

use crate::handlers::asset::{AssetEntry, asset_routes, javascript};
use crate::state::RequestStore;

const ASSETS: &[AssetEntry] = &[
    javascript!("/assets", "/app.js"),
    javascript!("/assets", "/cluster-plots.js"),
    javascript!("/assets", "/compare.js"),
    javascript!("/assets", "/condition-picker.js"),
    javascript!("/assets", "/dependency-explorer.js"),
    javascript!("/assets", "/editor-sizing.js"),
    javascript!("/assets", "/frequency.js"),
    javascript!("/assets", "/i18n.js"),
    javascript!("/assets", "/numbers.js"),
    javascript!("/assets", "/preferences.js"),
    javascript!("/assets", "/query-library.js"),
    javascript!("/assets", "/passage.js"),
    javascript!("/assets", "/reader.js"),
    javascript!("/assets", "/results-explorer.js"),
    javascript!("/assets", "/search-scope.js"),
    javascript!("/assets", "/views.js"),
    (
        "/app.css",
        include_bytes!("../../assets/app.css"),
        "text/css; charset=utf-8",
    ),
    (
        "/frequency.css",
        include_bytes!("../../assets/frequency.css"),
        "text/css; charset=utf-8",
    ),
    (
        "/compare.css",
        include_bytes!("../../assets/compare.css"),
        "text/css; charset=utf-8",
    ),
    (
        "/vendor/htmx.min.js",
        include_bytes!("../../assets/vendor/htmx.min.js"),
        "text/javascript; charset=utf-8",
    ),
    (
        "/vendor/htmx-ext-sse.min.js",
        include_bytes!("../../assets/vendor/htmx-ext-sse.min.js"),
        "text/javascript; charset=utf-8",
    ),
    (
        "/i18n/en.json",
        include_bytes!("../../assets/i18n/en.json"),
        "application/json; charset=utf-8",
    ),
    (
        "/i18n/ja.json",
        include_bytes!("../../assets/i18n/ja.json"),
        "application/json; charset=utf-8",
    ),
];

pub fn routes() -> Router<RequestStore> {
    asset_routes(ASSETS)
}
