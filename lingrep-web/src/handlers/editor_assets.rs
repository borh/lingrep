use axum::Router;

use crate::handlers::asset::{AssetEntry, asset_routes, javascript};
use crate::state::RequestStore;

const ASSETS: &[AssetEntry] = &[
    javascript!("/assets/editor", "/language.js"),
    javascript!("/assets/editor", "/pattern-editor.js"),
    (
        "/pattern-editor.css",
        include_bytes!("../../assets/editor/pattern-editor.css"),
        "text/css; charset=utf-8",
    ),
    (
        "/vendor/web-tree-sitter.js",
        include_bytes!("../../assets/editor/vendor/web-tree-sitter.js"),
        "text/javascript; charset=utf-8",
    ),
    (
        "/vendor/web-tree-sitter.wasm",
        include_bytes!("../../assets/editor/vendor/web-tree-sitter.wasm"),
        "application/wasm",
    ),
    (
        "/vendor/tree-sitter-lingrep.wasm",
        include_bytes!("../../assets/editor/vendor/tree-sitter-lingrep.wasm"),
        "application/wasm",
    ),
    (
        "/vendor/codemirror.js",
        include_bytes!("../../assets/editor/vendor/codemirror.js"),
        "text/javascript; charset=utf-8",
    ),
    (
        "/vendor/highlights.scm",
        include_bytes!("../../assets/editor/vendor/highlights.scm"),
        "text/plain; charset=utf-8",
    ),
    (
        "/vendor/manifest.json",
        include_bytes!("../../assets/editor/vendor/manifest.json"),
        "application/json",
    ),
    (
        "/label-names.json",
        lingrep_core::fsm::LABEL_NAMES_JSON.as_bytes(),
        "application/json",
    ),
];

pub fn routes() -> Router<RequestStore> {
    asset_routes(ASSETS)
}
