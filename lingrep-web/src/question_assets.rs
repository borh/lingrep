use askama::Template;
use axum::{
    Router,
    extract::Path,
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde_json::Value;

use crate::state::RequestStore;

#[derive(Template)]
#[template(path = "partials/help_dialog.html")]
struct HelpDialog;

const INDEX: &str = include_str!("../question-ui/index.html");

pub(crate) fn routes() -> Router<RequestStore> {
    Router::new().route("/{asset}", get(asset))
}

pub(crate) fn page(seed: Value, frequency_view: bool) -> Html<String> {
    let json = seed
        .to_string()
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    Html(
        INDEX
            .replace(
                "<template id=\"metadata-controls\"></template>",
                include_str!("../templates/partials/metadata_controls.html"),
            )
            .replace(
                "<template id=\"site-routes\"></template>",
                &site_routes("question"),
            )
            .replace(
                "<template id=\"published-tables\"></template>",
                if frequency_view {
                    r#" <a href="frequencies" data-t="browseTables">Browse published tables</a>"#
                } else {
                    ""
                },
            )
            .replace(
                "</body>",
                &format!(
                    "{HelpDialog}<script id=\"question-seed\" type=\"application/json\">{json}</script></body>"
                ),
            ),
    )
}

/// The header's route links, the same on every page, with `current` marked
/// as the current page. Frequencies and Compare belong to Question.
/// Similar Words requires word vectors.
///
/// The Sample debugger opens in a new tab from every page but its own, so
/// that following the link keeps the page's unsaved state.
pub(crate) fn site_routes(current: &str) -> String {
    let current = match current {
        "compare" | "frequencies" => "question",
        page => page,
    };
    let link = |href: &str, page: &str, question_key: &str, key: &str, label: &str, extra: &str| {
        let marked = if page == current {
            r#" aria-current="page""#
        } else {
            ""
        };
        format!(
            r#"<a href="{href}"{extra}{marked} data-t="{question_key}" data-i18n="{key}">{label}</a>"#
        )
    };
    let mut routes = String::from(
        r#"<nav class="routes" aria-label="lingrep"><a class="brand" href="./">lingrep</a>"#,
    );
    routes += &link(
        "./",
        "question",
        "questionNav",
        "nav.question",
        "Question",
        "",
    );
    routes += &link(
        "workbench",
        "corpus",
        "incumbentNav",
        "nav.workbench",
        "Analysis tools",
        "",
    );
    if crate::patterns::has_word_vectors() {
        routes += &link(
            "neighbors",
            "neighbors",
            "neighborsNav",
            "nav.neighbors",
            "Similar Words",
            "",
        );
    }
    let new_tab = if current == "sample" {
        ""
    } else {
        r#" target="_blank" rel="noopener""#
    };
    routes += &link(
        "sample",
        "sample",
        "sampleNav",
        "nav.sample",
        "Sample debugger",
        new_tab,
    );
    let help_dialog = if current == "help" {
        ""
    } else {
        r#" target="_blank" rel="noopener" data-site-help-open aria-haspopup="dialog" aria-controls="site-help""#
    };
    routes += &link("help", "help", "helpNav", "nav.help", "Help", help_dialog);
    routes + "</nav>"
}

async fn asset(Path(name): Path<String>, headers: HeaderMap) -> Response {
    use crate::handlers::asset::{AssetEntry, javascript, static_asset};
    const ASSETS: &[AssetEntry] = &[
        (
            "site.css",
            include_bytes!("../question-ui/site.css"),
            "text/css; charset=utf-8",
        ),
        (
            "metadata.css",
            include_bytes!("../question-ui/metadata.css"),
            "text/css; charset=utf-8",
        ),
        (
            "style.css",
            include_bytes!("../question-ui/style.css"),
            "text/css; charset=utf-8",
        ),
        javascript!("/question-ui/", "app.js"),
        javascript!("/question-ui/", "composer.js"),
        javascript!("/question-ui/", "dependency-panel.js"),
        javascript!("/question-ui/", "dependency.js"),
        javascript!("/question-ui/", "difference.js"),
        javascript!("/question-ui/", "document.js"),
        javascript!("/question-ui/", "inspector.js"),
        javascript!("/question-ui/", "location.js"),
        javascript!("/question-ui/", "model.js"),
        javascript!("/question-ui/", "pages.js"),
        javascript!("/question-ui/", "query.js"),
        javascript!("/question-ui/", "reader.js"),
        javascript!("/question-ui/", "results.js"),
        javascript!("/question-ui/", "sections.js"),
        javascript!("/question-ui/", "service.js"),
        javascript!("/question-ui/", "state.mjs"),
        javascript!("/question-ui/", "theme.js"),
    ];
    match ASSETS.iter().find(|entry| entry.0 == name) {
        Some((_, bytes, mime)) => static_asset(&headers, bytes, mime),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[test]
    fn seed_is_inert_json_and_round_trips_script_delimiters() {
        let source = "p := [text=\"</script><img src=x onerror=alert(1)> & \"];.\u{2028}\u{2029}";
        let expected = serde_json::json!({"source":source,"run":"0"});
        let html = page(expected.clone(), false).0;
        assert!(!html.contains("<base"));
        assert!(!html.contains("</script><img"));
        let json = html
            .split("id=\"question-seed\" type=\"application/json\">")
            .nth(1)
            .unwrap()
            .split("</script>")
            .next()
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(json).unwrap(), expected);
        assert!(!json.contains(['<', '>', '&', '\u{2028}', '\u{2029}']));
        assert!(html.contains("src=\"assets/questions/app.js\""));
    }

    #[test]
    fn quantitative_views_belong_to_the_question() {
        let header = |frequency_view| {
            let html = page(serde_json::json!({}), frequency_view).0;
            let (_, routes) = html.split_once("<nav class=\"routes\"").unwrap();
            routes.split_once("</nav>").unwrap().0.to_owned()
        };
        let served = header(true);
        assert!(!served.contains(r#"href="frequencies""#));
        assert!(!served.contains(r#"href="compare""#));
        assert!(served.contains(r#"<a href="help""#));
        let plain = header(false);
        assert!(!plain.contains("frequencies"));
        assert!(plain.contains(r#"<a href="help""#));
        // Every page lists the same places, the question page included.
        for html in [&served, &plain] {
            assert!(html.contains(r#"<a href="workbench" data-t="incumbentNav""#));
            assert!(
                html.contains(
                    r#"<a href="sample" target="_blank" rel="noopener" data-t="sampleNav""#
                )
            );
        }
    }

    #[tokio::test]
    async fn root_assets_workbench_and_security_survive_a_nested_mount() {
        let app = crate::app_router_at(
            RequestStore::default(),
            &crate::BasePath::parse("/research/tools").unwrap(),
        );
        for path in [
            "/research/tools/",
            "/research/tools/workbench",
            "/research/tools/assets/questions/style.css",
            "/research/tools/assets/questions/site.css",
            "/research/tools/assets/questions/theme.js",
            "/research/tools/assets/questions/app.js",
            "/research/tools/assets/questions/service.js",
            "/research/tools/assets/questions/pages.js",
            "/research/tools/assets/questions/query.js",
            "/research/tools/assets/questions/inspector.js",
            "/research/tools/assets/questions/reader.js",
            "/research/tools/assets/questions/results.js",
            "/research/tools/assets/questions/dependency.js",
            "/research/tools/assets/questions/dependency-panel.js",
            "/research/tools/assets/questions/state.mjs",
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert!(
                response.headers()["content-security-policy"]
                    .to_str()
                    .unwrap()
                    .contains("base-uri 'none'")
            );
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
            if path == "/research/tools/" {
                assert!(body.contains("id=\"question-seed\""));
                assert!(!body.contains("<base"));
            }
            if path.ends_with("workbench") {
                assert!(body.contains("data-query-tab"));
                assert!(!body.contains("id=\"question-seed\""));
            }
        }
        for path in [
            "/assets/questions/app.js",
            "/research/tools/assets/questions/private.rs",
            "/research/tools/assets/questions/index.html",
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }
}
