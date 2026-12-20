#![allow(clippy::panic, clippy::panic_in_result_fn, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::{
    extract::Request,
    http::StatusCode,
    middleware::Next,
    response::{Html, IntoResponse, Response},
};
use clap::Parser;
use futures::FutureExt as _;
use lingrep_core::token_match::TokenInfo;
use serde_json::json;
use thirtyfour::prelude::*;
use tokio::net::TcpListener;

use crate::frequency_e2e_test::{driver, observed, two_frames, wait_for};
use crate::layout_e2e_test::emulate_color_scheme;

#[allow(dead_code, clippy::duplicate_mod)]
#[path = "../suite/v6_support.rs"]
mod support;

const SEED: &str = "seed := [upos=NOUN].\n";

const HANDED: &str = "handed := [text=x].";

/// A Sample draft edited from some other seed, as `pattern-editor.js` stores it.
const SAVED_DRAFT: &str = r#"{"seed":"0:0","draft":"saved := [].\n"}"#;

const GATEWAY_PAGE: &str =
    "<html><head><title>503</title></head><body><h1>Service Unavailable</h1></body></html>";

struct Served {
    base: String,
    store: lingrep_web::state::RequestStore,
    gateway_down: Arc<AtomicBool>,
    server: tokio::task::JoinHandle<()>,
    _artifact: support::ArtifactFixture,
    _dictionary: lingrep_core::testing::MiniDictionary,
}

async fn answer_as_gateway(down: Arc<AtomicBool>, request: Request, next: Next) -> Response {
    if down.load(Ordering::SeqCst) && request.uri().path().ends_with("/api/sample") {
        return (StatusCode::SERVICE_UNAVAILABLE, Html(GATEWAY_PAGE)).into_response();
    }
    next.run(request).await
}

async fn serve() -> Served {
    serve_sectioned(false).await
}

async fn serve_sectioned(sectioned: bool) -> Served {
    let artifact = if sectioned {
        let words = ["HIT", "HIT", "OTHER", "rare", "OTHER", "HIT", "HIT"];
        support::build_artifact_with_sections(
            vec![(
                "doc.md",
                0,
                false,
                words
                    .iter()
                    .map(|word| vec![TokenInfo::default().with_orth(*word)])
                    .collect(),
            )],
            (0..words.len())
                .map(|i| {
                    vec![
                        if i % 2 == 0 {
                            "introduction"
                        } else {
                            "methods"
                        }
                        .into(),
                    ]
                })
                .collect(),
        )
    } else {
        support::build_artifact(vec![(
            "doc.md",
            0,
            false,
            vec![vec![TokenInfo::default().with_orth("x")]],
        )])
    };
    let seed = artifact.directory.path().join("seed.lx");
    std::fs::write(&seed, if sectioned { "fragment unused := [text=NOT].\nhigh := [text=HIT].\nmedium := [text=OTHER].\nlow := [text=rare]." } else { SEED }).unwrap();
    let dictionary = lingrep_core::testing::MiniDictionary::new();
    let argv: Vec<&std::ffi::OsStr> = vec![
        "lingrep-web".as_ref(),
        "--dict-path".as_ref(),
        dictionary.path().as_os_str(),
        "--input".as_ref(),
        artifact.path.as_os_str(),
        "--patterns".as_ref(),
        seed.as_os_str(),
        "--base-path".as_ref(),
        "/sub".as_ref(),
    ];
    let args = lingrep_web::Args::try_parse_from(argv).unwrap();
    let config = lingrep_web::serve::config(&args).unwrap();
    let store = lingrep_web::serve::store(&args, config).await.unwrap();
    let gateway_down = Arc::new(AtomicBool::new(false));
    let down = Arc::clone(&gateway_down);
    let app = lingrep_web::app_router_at(store.clone(), &args.base_path).layer(
        axum::middleware::from_fn(move |request, next| {
            answer_as_gateway(Arc::clone(&down), request, next)
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/sub/sample", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Served {
        base,
        store,
        gateway_down,
        server,
        _artifact: artifact,
        _dictionary: dictionary,
    }
}

const RECORD_RUNS: &str = "window.__runs = []; \
    document.addEventListener('htmx:configRequest', (event) => { \
      if (event.detail.path.includes('api/sample')) __runs.push(event.detail.formData.get('pattern')); });";

const RESULTS: &str = "return !!document.querySelector('#sample-results > .sample-results')";

const CHECKED: &str = "const status = document.querySelector('#sample-pattern-status')?.textContent; \
    return !!status && status !== 'Checking…'";

const STATUS: &str = "return document.querySelector('[data-sample-status]').textContent";

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn the_sample_page_posts_one_run_on_arrival() -> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    driver
        .cdp()
        .send_raw(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": RECORD_RUNS}),
        )
        .await?;
    let result: WebDriverResult<()> = async {
        driver.goto(&served.base).await?;
        wait_for(&driver, RESULTS, "results for the served pattern").await?;
        wait_for(&driver, CHECKED, "the editor's first check").await?;
        observed(
            &driver,
            "return __runs",
            json!([SEED]),
            "runs on arrival with the editor",
        )
        .await?;

        let draft = "draft := [upos=VERB].\n";
        driver
            .execute(
                "const pattern = document.querySelector('#sample-pattern'); pattern.value = arguments[0]; \
                 pattern.dispatchEvent(new Event('input', {bubbles: true}));",
                vec![json!(draft)],
            )
            .await?;
        wait_for(&driver, "return __runs.length === 2", "a run for the edited pattern").await?;
        driver.refresh().await?;
        wait_for(&driver, RESULTS, "results for the restored draft").await?;
        wait_for(&driver, CHECKED, "the editor's first check of the draft").await?;
        observed(
            &driver,
            "return __runs",
            json!([draft]),
            "runs on a reload that restores a draft",
        )
        .await?;

        driver.cdp().send_raw("Network.enable", json!({})).await?;
        driver
            .cdp()
            .send_raw(
                "Network.setBlockedURLs",
                json!({"urls": ["*/editor/vendor/codemirror.js"]}),
            )
            .await?;
        driver.refresh().await?;
        wait_for(
            &driver,
            "return document.querySelector('#sample-pattern').dataset.lxEnhancement === 'unavailable'",
            "the editor to fail to load",
        )
        .await?;
        wait_for(&driver, RESULTS, "results without the editor").await?;
        observed(
            &driver,
            "return __runs",
            json!([draft]),
            "runs on arrival without the editor",
        )
        .await?;

        let edited = "edited := [upos=ADJ].\n";
        driver
            .execute(
                "const pattern = document.querySelector('#sample-pattern'); pattern.value = arguments[0]; \
                 pattern.dispatchEvent(new Event('input', {bubbles: true}));",
                vec![json!(edited)],
            )
            .await?;
        wait_for(
            &driver,
            "return __runs.length === 2",
            "a run for a pattern edited without the editor",
        )
        .await?;
        observed(
            &driver,
            "return __runs",
            json!([draft, edited]),
            "runs after an edit without the editor",
        )
        .await
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn tab_moves_focus_out_of_the_pattern_editor_without_editing_it() -> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let result: WebDriverResult<()> = async {
        driver.goto(&served.base).await?;
        wait_for(&driver, CHECKED, "the editor's first check").await?;
        let content = driver.find(By::Css("#sample-editor .cm-content")).await?;
        content.click().await?;
        content.send_keys(Key::Tab).await?;
        observed(
            &driver,
            "return [document.querySelector('#sample-pattern').value,              !!document.activeElement.closest('.cm-editor')]",
            json!([SEED, false]),
            "the pattern and the focus after Tab",
        )
        .await
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn a_sample_sentence_becomes_an_example_and_a_counterexample_that_are_checked()
-> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let set = "const field = document.querySelector(arguments[0]); field.value = arguments[1]; \
               field.dispatchEvent(new Event('input', {bubbles: true}));";
    let claims =
        "return document.querySelector('[data-sample-claims]')?.dataset.sampleClaims ?? null";
    let result: WebDriverResult<()> = async {
        driver.goto(&served.base).await?;
        wait_for(&driver, CHECKED, "the editor's first check").await?;
        driver
            .execute(set, vec![json!("#sample-text"), json!("猫\n鳥")])
            .await?;
        driver
            .execute(set, vec![json!("#sample-pattern"), json!("pattern p := [text=猫].\n")])
            .await?;
        wait_for(
            &driver,
            "return !!document.querySelector('button[data-sample-bar]') \
             && !!document.querySelector('[data-claim-insert=counterexamples]')",
            "a match bar and the counterexample action",
        )
        .await?;
        // The example action belongs to a match and is shown with its detail.
        driver
            .execute("document.querySelector('button[data-sample-bar]').click()", vec![])
            .await?;
        wait_for(
            &driver,
            "return !!document.querySelector('[data-sample-detail] [data-claim-insert=examples]') \
             && document.querySelector('[data-sample-detail] [data-sample-consumed]') !== null",
            "the selected match's detail with its example action",
        )
        .await?;
        observed(&driver, claims, json!(null), "claims before any is declared").await?;

        driver
            .execute(
                "document.querySelector('[data-claim-insert=examples]').click()",
                vec![],
            )
            .await?;
        wait_for(
            &driver,
            "return document.querySelector('[data-sample-claims]')?.dataset.sampleClaims === 'hold' \
             && !document.querySelector('[data-claim-insert=examples]')",
            "the added example to be checked and no longer offered",
        )
        .await?;
        driver
            .execute(
                "document.querySelector('[data-claim-insert=counterexamples]').click()",
                vec![],
            )
            .await?;
        wait_for(
            &driver,
            "return !document.querySelector('[data-claim-insert]')",
            "the added counterexample to be no longer offered",
        )
        .await?;
        observed(
            &driver,
            "return [document.querySelector('#sample-pattern').value, \
             document.querySelector('.sample-claims-summary').dataset.i18nArgs]",
            json!([
                "examples: [\"猫\"]\ncounterexamples: [\"鳥\"]\npattern p := [text=猫].\n",
                "{\"checked\": 2}"
            ]),
            "the edited pattern and the claims checked",
        )
        .await
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn the_theme_switch_overrides_the_system_theme_and_is_kept_across_pages()
-> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let theme = "return [document.documentElement.dataset.theme ?? null, \
                 getComputedStyle(document.documentElement).colorScheme, \
                 getComputedStyle(document.body).backgroundColor, \
                 document.querySelector('[data-theme-toggle]').getAttribute('aria-label'), \
                 !!document.head.querySelector('meta[name=darkreader-lock]')]";
    let result: WebDriverResult<()> = async {
        emulate_color_scheme(&driver.cdp(), "light").await?;
        driver.goto(&served.base).await?;
        wait_for(&driver, RESULTS, "the sample page").await?;
        observed(
            &driver,
            theme,
            json!([
                null,
                "light dark",
                "rgb(253, 252, 249)",
                "Switch to dark theme",
                true
            ]),
            "the system theme before any choice",
        )
        .await?;
        driver
            .execute(
                "document.querySelector('[data-theme-toggle]').click()",
                vec![],
            )
            .await?;
        let dark = json!(["dark", "dark", "rgb(21, 23, 27)", "Switch to light theme", true]);
        observed(&driver, theme, dark.clone(), "the chosen theme").await?;
        // The question page is a separate document with its own scripts.
        let sample = driver.window().await?;
        driver.switch_to_window(driver.new_tab().await?).await?;
        driver.goto(served.base.trim_end_matches("sample")).await?;
        wait_for(
            &driver,
            "return !!document.querySelector('header.site [data-theme-toggle]')",
            "the question page's header",
        )
        .await?;
        observed(&driver, theme, dark.clone(), "the same choice on the question page").await?;
        driver
            .find(By::Css("[data-theme-toggle]"))
            .await?
            .click()
            .await?;
        driver.switch_to_window(sample).await?;
        wait_for(
            &driver,
            "return document.documentElement.dataset.theme === 'light'",
            "the choice applied to the open sample tab",
        )
        .await?;
        driver.execute(
            "localStorage.setItem('lingrep:theme','dark'); window.dispatchEvent(new PageTransitionEvent('pageshow',{persisted:true}));",
            vec![],
        ).await?;
        observed(&driver, theme, dark, "a restored tab reads the current theme even after a missed storage event").await?;
        Ok(())
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn a_pattern_error_marks_the_previous_results_until_the_pattern_compiles_again()
-> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let set = "const field = document.querySelector(arguments[0]); field.value = arguments[1]; \
               field.dispatchEvent(new Event('input', {bubbles: true}));";
    let shows = |stale: bool, bars: usize| {
        format!(
            "return !document.querySelector('[data-sample-stale]').hidden === {stale} \
             && document.querySelector('#sample-results').hasAttribute('data-stale') === {stale} \
             && document.querySelectorAll('button[data-sample-bar]').length === {bars}"
        )
    };
    let result: WebDriverResult<()> = async {
        driver.goto(&served.base).await?;
        wait_for(&driver, CHECKED, "the editor's first check").await?;
        driver
            .execute(set, vec![json!("#sample-text"), json!("猫")])
            .await?;
        driver
            .execute(
                set,
                vec![json!("#sample-pattern"), json!("pattern p := [text=猫].\n")],
            )
            .await?;
        wait_for(&driver, &shows(false, 1), "results of a valid pattern").await?;
        driver
            .execute(
                set,
                vec![json!("#sample-pattern"), json!("pattern p := [text=猫\n")],
            )
            .await?;
        wait_for(&driver, &shows(true, 1), "the same results, marked").await?;
        observed(
            &driver,
            "return getComputedStyle(document.querySelector('#sample-results')).opacity",
            json!("1"),
            "full opacity on stale results",
        )
        .await?;
        driver
            .execute(
                set,
                vec![json!("#sample-pattern"), json!("pattern p := [text=犬].\n")],
            )
            .await?;
        wait_for(&driver, &shows(false, 0), "results of the repaired pattern")
            .await
            .map(drop)
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn sample_annotations_fit_on_mobile_and_keep_full_names_on_selection() -> WebDriverResult<()>
{
    let driver = driver().await?;
    let served = serve().await;
    let result: WebDriverResult<()> = async {
        let name = "an_annotation_name_that_cannot_fit_inside_a_single_token_cell";
        driver.goto(&served.base).await?;
        wait_for(&driver, CHECKED, "the editor's first check").await?;
        crate::resize(&driver, 320, 900).await?;
        driver
            .execute(
                r#"for (const [id, value] of arguments[0]) {
                     const field = document.getElementById(id);
                     field.value = value;
                     field.dispatchEvent(new Event('input', {bubbles: true}));
                   }"#,
                vec![json!([
                    ["sample-text", "猫"],
                    ["sample-pattern", &format!("pattern p := (?<{name}> [text=猫]).")],
                ])],
            )
            .await?;
        wait_for(
            &driver,
            "return !!document.querySelector('button[data-sample-capture]')",
            "the capture annotation",
        )
        .await?;
        observed(
            &driver,
            r#"const button = document.querySelector('button[data-sample-capture]');
               const label = button.querySelector('.sample-bar-label');
               return label.getBoundingClientRect().right <= button.getBoundingClientRect().right
                   && getComputedStyle(label).textOverflow === 'ellipsis';"#,
            json!(true),
            "the annotation contained by its button",
        )
        .await?;
        driver
            .execute(
                "document.querySelector('button[data-sample-capture]').scrollIntoView({block:'center'})",
                Vec::new(),
            )
            .await?;
        two_frames(&driver).await?;
        driver.find(By::Css("button[data-sample-capture]")).await?.click().await?;
        observed(
            &driver,
            "return document.querySelector('[data-sample-panel]:not([hidden]) [data-sample-capture-row][data-selected] th').textContent",
            json!(name),
            "the full selected capture name",
        )
        .await
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn a_match_token_and_the_pattern_element_that_consumed_it_highlight_each_other()
-> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let set = "const field = document.querySelector(arguments[0]); field.value = arguments[1]; \
               field.dispatchEvent(new Event('input', {bubbles: true}));";
    let pattern = "fragment 動物 := [text=猫].\npattern 動物の組 := @動物 [text=と] [text=犬].\n";
    let offset = |needle: &str| {
        pattern
            .find(needle)
            .and_then(|byte| pattern.get(..byte))
            .map(|before| before.encode_utf16().count())
    };
    let place_cursor = "return import(new URL('assets/editor/pattern-editor.js', document.baseURI).href) \
        .then((editor) => { editor.selectSource(document.querySelector('#sample-pattern'), arguments[0]); return true; })";
    let consumed = "return [...document.querySelectorAll('[data-sample-token][data-source-hit]')] \
        .map((token) => token.textContent.trim())";
    let result: WebDriverResult<()> = async {
        driver.goto(&served.base).await?;
        wait_for(&driver, CHECKED, "the editor's first check").await?;
        driver
            .execute(set, vec![json!("#sample-text"), json!("猫と犬")])
            .await?;
        driver
            .execute(set, vec![json!("#sample-pattern"), json!(pattern)])
            .await?;
        wait_for(
            &driver,
            "return document.querySelectorAll('button[data-sample-bar]').length === 1 \
             && document.querySelectorAll('.kwic-token-match[data-source-ranges]').length === 3",
            "one match of three tokens with source ranges",
        )
        .await?;

        driver
            .execute(
                "document.querySelector('.kwic-token-match[data-source-ranges]').click()",
                vec![],
            )
            .await?;
        let marks = "return [...document.querySelectorAll('.cm-sample-source')].map((mark) => mark.textContent).join('')";
        observed(
            &driver,
            marks,
            json!("[text=猫]@動物"),
            "the fragment element and the reference marked for 猫",
        )
        .await?;

        driver
            .execute("document.querySelector('button[data-sample-bar]').click()", vec![])
            .await?;
        observed(&driver, marks, json!("動物の組"), "the matched pattern definition").await?;

        driver
            .execute(place_cursor, vec![json!(offset("@動物 [text=と]").map(|at| at + 1))])
            .await?;
        observed(&driver, consumed, json!(["猫"]), "the token the reference consumed").await?;
        driver
            .execute(place_cursor, vec![json!(offset("[text=犬]").map(|at| at + 2))])
            .await?;
        observed(&driver, consumed, json!(["犬"]), "the token the element consumed").await
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn the_editor_shows_the_diagram_of_the_definition_at_the_cursor() -> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let set = "const field = document.querySelector(arguments[0]); field.value = arguments[1]; \
               field.dispatchEvent(new Event('input', {bubbles: true}));";
    let pattern = "fragment N := [text=猫].\npattern p := @N [text=だ].\n";
    let place_cursor = "return import(new URL('assets/editor/pattern-editor.js', document.baseURI).href) \
        .then((editor) => { editor.selectSource(document.querySelector('#sample-pattern'), arguments[0]); return true; })";
    // The definition named, whether the drawing spells out the fragment's
    // test, and whether the panel is marked stale.
    let shows = |name: &str, fragment_body: bool, stale: bool| {
        format!(
            "const panel = document.querySelector('[data-pattern-diagram]'); \
             const svg = panel.querySelector('svg.pattern-fsm-svg'); \
             return !!svg && svg.clientWidth <= panel.clientWidth && panel.querySelector('[data-diagram-name]').textContent === '{name}' \
               && svg.textContent.includes('猫') === {fragment_body} \
               && panel.hasAttribute('data-stale') === {stale}"
        )
    };
    let result: WebDriverResult<()> = async {
        driver.goto(&served.base).await?;
        wait_for(&driver, CHECKED, "the editor's first check").await?;
        driver
            .execute(set, vec![json!("#sample-pattern"), json!(pattern)])
            .await?;
        driver
            .execute(
                "document.querySelector('[data-pattern-diagram]').open = true",
                vec![],
            )
            .await?;

        driver
            .execute(
                place_cursor,
                vec![json!(pattern.encode_utf16().count() - 4)],
            )
            .await?;
        wait_for(&driver, &shows("p", false, false), "the diagram of p").await?;
        driver
            .execute(
                "document.querySelector('[data-diagram-expand]').click()",
                vec![],
            )
            .await?;
        wait_for(
            &driver,
            &shows("p", true, false),
            "the expanded diagram of p",
        )
        .await?;

        driver.execute(place_cursor, vec![json!(12)]).await?;
        wait_for(&driver, &shows("N", true, false), "the diagram of N").await?;

        driver
            .execute(
                set,
                vec![json!("#sample-pattern"), json!("fragment N := [text=猫.")],
            )
            .await?;
        wait_for(
            &driver,
            &shows("N", true, true),
            "the previous diagram, stale",
        )
        .await?;
        Ok(())
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn a_failed_sample_run_shows_the_servers_reason_but_not_a_gateway_page() -> WebDriverResult<()>
{
    let driver = driver().await?;
    let served = serve().await;
    let run = "document.querySelector('.sample-form button[type=submit]').click()";
    let result: WebDriverResult<()> = async {
        driver.goto(&served.base).await?;
        wait_for(&driver, RESULTS, "results for the served pattern").await?;
        driver
            .execute(
                "document.querySelector('#sample-text').value = 'あ'.repeat(30000);",
                Vec::new(),
            )
            .await?;
        driver.execute(run, Vec::new()).await?;
        wait_for(
            &driver,
            "return document.querySelector('#sample-results > .error[role=status]')?.textContent \
               === 'The sample exceeds the test limits. Shorten it or search a corpus with this pattern.'",
            "the server's reason for rejecting the sample",
        )
        .await?;
        observed(
            &driver,
            STATUS,
            json!(""),
            "the status line beside the reason",
        )
        .await?;

        served.gateway_down.store(true, Ordering::SeqCst);
        driver.execute(run, Vec::new()).await?;
        wait_for(
            &driver,
            "return document.querySelector('[data-sample-status]').textContent \
               === 'Could not run this sample; previous results are still shown.'",
            "the failed run in the status line",
        )
        .await?;
        observed(
            &driver,
            "return document.querySelector('#sample-results').textContent.trim()",
            json!("The sample exceeds the test limits. Shorten it or search a corpus with this pattern."),
            "the results after a gateway's error page",
        )
        .await
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn a_reload_shows_the_draft_and_a_followed_link_shows_its_pattern() -> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let index = format!("{}workbench", served.base.trim_end_matches("sample"));
    let link = |pattern: &str| {
        let query = lingrep_web::permalink::encode_query_only(pattern, "default", None, None);
        format!("{index}{}", query.unwrap())
    };
    let shown = "return document.querySelector('.pattern-editor .cm-content') \
        && document.querySelector('#corpus-pattern').value";
    let draft = "draft := [upos=VERB].\n";
    let result: WebDriverResult<()> = async {
        driver.goto(&index).await?;
        wait_for(&driver, shown, "the editor on Corpus Search").await?;
        driver
            .execute(
                "const pattern = document.querySelector('#corpus-pattern'); pattern.value = arguments[0]; \
                 pattern.dispatchEvent(new Event('input', {bubbles: true}));",
                vec![json!(draft)],
            )
            .await?;
        driver.refresh().await?;
        wait_for(&driver, shown, "the editor after a reload").await?;
        observed(&driver, shown, json!(draft), "the pattern after a reload").await?;

        for (pattern, what) in [
            (SEED, "a link to the pattern the draft was edited from"),
            ("linked := [upos=ADJ].\n", "a link to another pattern"),
        ] {
            driver.goto(link(pattern)).await?;
            wait_for(&driver, shown, what).await?;
            observed(&driver, shown, json!(pattern), what).await?;
        }

        driver.goto(&index).await?;
        wait_for(&driver, shown, "the editor on a later visit").await?;
        observed(
            &driver,
            shown,
            json!(draft),
            "the pattern on a later visit without a link",
        )
        .await
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn the_overlapping_matches_option_changes_which_patterns_are_counted() -> WebDriverResult<()>
{
    let driver = driver().await?;
    let served = serve().await;
    let index = format!("{}workbench", served.base.trim_end_matches("sample"));
    let counts = "const rows = [...document.querySelectorAll('#pattern-table tbody tr')] \
        .map((row) => [row.querySelector('.pattern-selector').textContent.trim(), Number(row.dataset.exactTotal)]) \
        .filter(([name]) => name === 'kept' || name === 'lost'); \
        return JSON.stringify(Object.fromEntries(rows))";
    let result: WebDriverResult<()> = async {
        driver.goto(&index).await?;
        wait_for(
            &driver,
            "return !!document.querySelector('.pattern-editor .cm-content')",
            "the editor on Corpus Search",
        )
        .await?;
        for (overlaps, expected) in [
            ("longest", r#"{"kept":1,"lost":0}"#),
            ("catalog", r#"{"kept":1,"lost":1}"#),
        ] {
            driver
                .execute(
                    "const pattern = document.querySelector('#corpus-pattern'); \
                     pattern.value = 'kept := [text=x].\\nlost := [].\\n'; \
                     pattern.dispatchEvent(new Event('input', {bubbles: true})); \
                     const select = document.querySelector('select[name=overlaps]'); \
                     select.value = arguments[0]; \
                     select.dispatchEvent(new Event('change', {bubbles: true})); \
                     document.querySelector('[data-corpus-search]').requestSubmit();",
                    vec![json!(overlaps)],
                )
                .await?;
            wait_for(
                &driver,
                &format!("{counts} === '{expected}'"),
                &format!("the counts under {overlaps}: {expected}"),
            )
            .await?;
        }
        Ok(())
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn a_hit_opens_in_the_sample_debugger_with_stored_tokens_until_the_text_is_edited()
-> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let query = lingrep_web::permalink::encode_query_only(HANDED, "default", None, None).unwrap();
    let index = format!("{}workbench{query}", served.base.trim_end_matches("sample"));
    let result: WebDriverResult<()> = async {
        driver.goto(&served.base).await?;
        driver
            .execute(
                "localStorage.setItem('pattern-draft:sample-pattern', arguments[0])",
                vec![json!(SAVED_DRAFT)],
            )
            .await?;
        driver.goto(&index).await?;
        let row = driver
            .query(By::Css(".kwic-row"))
            .wait(
                std::time::Duration::from_secs(10),
                std::time::Duration::from_millis(50),
            )
            .and_clickable()
            .first()
            .await?;
        crate::frequency_e2e_test::two_frames(&driver).await?;
        row.click().await?;
        let link = driver
            .query(By::Css("a[data-debug-sentence]"))
            .wait(
                std::time::Duration::from_secs(10),
                std::time::Duration::from_millis(50),
            )
            .and_clickable()
            .first()
            .await?;
        driver.execute(
            "const getItem = localStorage.getItem.bind(localStorage); \
             Object.defineProperty(window, 'localStorage', {value: {getItem, \
               setItem(){throw new DOMException('full','QuotaExceededError')}}}); \
             document.querySelector('[data-theme-toggle]').click();",
            vec![],
        ).await?;
        let theme = "return document.documentElement.dataset.theme";
        let choice = driver.execute(theme, vec![]).await?.json().clone();
        let workbench = driver.window().await?;
        // A modified click opens the link's own address in a new tab; no
        // script on the Analysis tools page completes it.
        driver
            .action_chain()
            .key_down(crate::MOD)
            .click_element(&link)
            .key_up(crate::MOD)
            .perform()
            .await?;
        let mut opened = None;
        for _ in 0..200 {
            opened = driver
                .windows()
                .await?
                .into_iter()
                .find(|window| *window != workbench);
            if opened.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let opened = opened.expect("the debug link opens a new tab");
        observed(
            &driver,
            "return [location.pathname.endsWith('/workbench'), \
               localStorage.getItem('pattern-draft:sample-pattern'), \
               Object.keys(sessionStorage).filter((key) => key.includes('handoff'))]",
            json!([true, SAVED_DRAFT, []]),
            "the Analysis tools tab and the saved Sample draft after the link opens elsewhere",
        )
        .await?;
        driver.switch_to_window(opened).await?;
        wait_for(
            &driver,
            "return location.pathname.endsWith('/sample') \
               && new URLSearchParams(location.search).get('sentence') === '0' \
               && !!document.querySelector('[data-sample-stored]')",
            "the stored sentence in the Sample debugger",
        )
        .await?;
        wait_for(
            &driver,
            "return document.querySelector('#sample-pattern').value === 'handed := [text=x].' \
               && document.querySelectorAll('button[data-sample-bar]').length === 1 \
               && document.querySelector('#sample-text').value === 'x'",
            "the Analysis tools pattern matching the stored sentence",
        )
        .await?;
        driver
            .execute(
                "const text = document.querySelector('#sample-text'); \
                 text.value = 'x x'; \
                 document.querySelector('#sample-analyzer').value = 'vibrato'; \
                 text.dispatchEvent(new Event('input', {bubbles: true}));",
                vec![],
            )
            .await?;
        wait_for(
            &driver,
            "return !document.querySelector('[data-sample-stored]') \
               && !!document.querySelector('[data-sample-run] [data-i18n=\"sample.tokenized_by\"]') \
               && document.querySelector('[data-corpus-sentence-note] [data-i18n]').dataset.i18n === 'sample.opened_edited'",
            "the sample tokenizer after the text is edited",
        )
        .await?;
        driver
            .execute(
                "const text = document.querySelector('#sample-text'); \
                 text.value = text.defaultValue; \
                 document.querySelector('#sample-analyzer').value = 'auto'; \
                 text.dispatchEvent(new Event('input', {bubbles: true}));",
                vec![],
            )
            .await?;
        wait_for(
            &driver,
            "return !!document.querySelector('[data-sample-stored]') \
               && document.querySelector('[data-corpus-sentence-note] [data-i18n]').dataset.i18n === 'sample.opened_stored'",
            "stored analysis after restoring the original sentence",
        )
        .await?;
        observed(&driver, theme, choice.clone(), "the new debugger tab shares the theme").await?;
        driver.close_window().await?;
        driver.switch_to_window(workbench).await?;
        link.click().await?;
        wait_for(&driver, "return !!document.querySelector('[data-sample-stored]')", "same-tab debugger").await?;
        observed(&driver, theme, choice, "the debugger keeps the theme without persistent storage").await?;
        Ok(())
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn the_comparison_panel_posts_the_last_searched_and_the_edited_pattern() -> WebDriverResult<()>
{
    let driver = driver().await?;
    let served = serve().await;
    let index = format!("{}workbench", served.base.trim_end_matches("sample"));
    let note = "return document.querySelector('[data-compare-note]').dataset.i18n";
    let press = "document.querySelector('[data-pattern-compare]').open = true; \
                 document.querySelector('[data-compare-run]').click();";
    let set = "const pattern = document.querySelector('#corpus-pattern'); \
               pattern.value = arguments[0]; \
               pattern.dispatchEvent(new Event('input', {bubbles: true}));";
    let result: WebDriverResult<()> = async {
        driver.goto(&index).await?;
        wait_for(
            &driver,
            "return !!document.querySelector('.pattern-editor .cm-content')",
            "the editor on Corpus Search",
        )
        .await?;
        driver
            .execute(
                "window.__compare = []; \
                 document.addEventListener('htmx:configRequest', (event) => { \
                   if (event.detail.path.includes('api/pattern/compare')) __compare.push(event.detail.parameters); });",
                vec![],
            )
            .await?;
        driver.execute(press, vec![]).await?;
        wait_for(
            &driver,
            &format!("{note} === 'diff.no_search'"),
            "the note that no search has run",
        )
        .await?;

        driver.execute(set, vec![json!("kept := [text=x].\n")]).await?;
        driver
            .execute(
                "document.querySelector('[data-corpus-search]').requestSubmit();",
                vec![],
            )
            .await?;
        wait_for(
            &driver,
            "return !!document.querySelector('#pattern-table tbody tr')",
            "the search results",
        )
        .await?;
        driver.execute(press, vec![]).await?;
        wait_for(
            &driver,
            &format!("{note} === 'diff.same'"),
            "the note that the editor holds the searched pattern",
        )
        .await?;

        driver.execute(set, vec![json!("kept := [].\n")]).await?;
        driver
            .execute(
                "document.querySelector('[data-compare-level]').value = 'record';",
                vec![],
            )
            .await?;
        driver.execute(press, vec![]).await?;
        // The test server has no `ling` binary beside it, so the run itself
        // fails; the request and the swapped answer are what is checked.
        wait_for(
            &driver,
            "return !!document.querySelector('[data-compare-body] [data-compare-error]')",
            "the comparison's answer in the panel",
        )
        .await?;
        observed(
            &driver,
            "const sent = __compare[0]; \
             return JSON.stringify([__compare.length, sent.a, sent.b, sent.level, !!sent.corpus])",
            json!(r#"[1,"kept := [text=x].\n","kept := [].\n","record",true]"#),
            "the compared patterns and level",
        )
        .await?;

        // A one-sided occurrence of a comparison opens the reader on its sentence.
        driver
            .execute(
                "document.querySelector('[data-compare-body]').innerHTML = \
                   '<a href=\"#read=0.0.1&amp;scope=document\" data-compare-read=\"0.0.1\">x</a>'; \
                 document.querySelector('[data-compare-read]').click();",
                vec![],
            )
            .await?;
        wait_for(
            &driver,
            "return !!document.querySelector('[data-addressed-reader]')?.open \
               && location.hash.includes('read=0.0.1')",
            "the reader on the compared sentence",
        )
        .await?;
        Ok(())
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

const JAPANESE: &str = "try { localStorage.setItem('lingrep-web:locale:v1', 'ja'); } catch {}";

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn japanese_is_applied_to_stream_swaps_replaced_elements_and_attribute_slots()
-> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let index = format!("{}workbench", served.base.trim_end_matches("sample"));
    driver
        .cdp()
        .send_raw(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": JAPANESE}),
        )
        .await?;
    let result: WebDriverResult<()> = async {
        driver.goto(&index).await?;
        wait_for(
            &driver,
            "return document.documentElement.lang === 'ja'",
            "the Japanese locale",
        )
        .await?;
        observed(
            &driver,
            "return document.querySelector('.compound-control-group:has([name=derive_compounds])').title",
            json!("隣接する一致の連鎖から、複合項目を生成します。"),
            "a title on an element without a text slot",
        )
        .await?;

        wait_for(
            &driver,
            "return document.querySelector('#corpus-pattern-status')?.textContent.startsWith('パターンは有効です。')",
            "the editor's check result in Japanese",
        )
        .await?;

        driver
            .execute(
                "document.querySelector('[data-corpus-search]').requestSubmit()",
                Vec::new(),
            )
            .await?;
        wait_for(
            &driver,
            "return !!document.querySelector('#results .results-explorer')",
            "the results of the search",
        )
        .await?;
        observed(
            &driver,
            "return document.querySelector('#search-status .revision-status p').textContent",
            json!("検索が完了しました。"),
            "the status swapped in by the event stream",
        )
        .await?;
        observed(
            &driver,
            "return document.querySelector('#results .results-explorer').getAttribute('aria-label')",
            json!("コーパス検索結果"),
            "the label of the results swapped in out of band",
        )
        .await?;

        driver
            .execute(
                // Posted past the editor, which holds a pattern it has marked invalid.
                "const form = document.querySelector('[data-corpus-search]'); \
                 htmx.ajax('POST', form.getAttribute('hx-post'), {target: '#search-status', swap: 'innerHTML', \
                 values: {pattern: 'p := [upos=VERB', corpus: form.querySelector('input[name=corpus]').value}});",
                Vec::new(),
            )
            .await?;
        wait_for(
            &driver,
            "return !!document.querySelector('#search-status .revision-status span[lang=en]')",
            "the status of a pattern that does not compile",
        )
        .await?;
        observed(
            &driver,
            "const status = document.querySelector('#search-status .revision-status p'); \
             return [status.firstElementChild.textContent, status.lastElementChild.textContent.length > 0]",
            json!(["パターンをコンパイルできませんでした：", true]),
            "the Japanese sentence before the compiler's English diagnostic",
        )
        .await?;
        wait_for(
            &driver,
            "return document.querySelector('#search-stream').dataset.streamFinished === 'true'",
            "the stream to count the failure status as its end",
        )
        .await?;
        tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
        assert_eq!(
            driver
                .execute("return document.querySelector('.stream-lost') === null", vec![])
                .await?
                .json(),
            &json!(true),
            "a failed search does not report a lost stream"
        );

        driver
            .execute(
                "window.__context = document.querySelector('.corpus-context'); \
                 htmx.ajax('GET', 'api/corpus-context?k=default', {target: '.corpus-context', swap: 'outerHTML'});",
                Vec::new(),
            )
            .await?;
        wait_for(
            &driver,
            "return !__context.isConnected && !!document.querySelector('.corpus-context')",
            "the corpus context to be replaced",
        )
        .await?;
        observed(
            &driver,
            "const context = document.querySelector('.corpus-context'); \
             return [context.getAttribute('aria-label'), context.querySelector('[data-i18n=\"corpus.label\"]').textContent]",
            json!(["コーパス情報", "コーパス："]),
            "the corpus context that replaced the served one",
        )
        .await
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn missing_and_abandoned_search_streams_close_without_retries_or_lost_notices()
-> WebDriverResult<()> {
    use askama::Template as _;
    use lingrep_web::revision::{AttemptPhase, CancelReason, WorkbenchId};
    let driver = driver().await?;
    let served = serve().await;
    let registry = &served.store.coordinators;
    let permit = registry.acquire_scan_permit().await;
    let workbench = WorkbenchId::new("abandoned-stream");
    registry
        .accept_revision(
            workbench.clone(),
            served.store.corpora.resolve(None).unwrap(),
            lingrep_web::coordinator::RevisionRequest {
                source: "p := [].".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::pause();
    tokio::time::timeout(std::time::Duration::from_secs(40), async {
        loop {
            if registry
                .snapshot(&workbench)
                .await
                .unwrap()
                .state
                .is_terminal()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::resume();
    drop(permit);
    let cancelled = registry.snapshot(&workbench).await.unwrap();
    assert_eq!(
        cancelled.state.current_attempt().unwrap().phase,
        AttemptPhase::Cancelled(CancelReason::Abandoned)
    );
    let result: WebDriverResult<()> = async {
        driver.goto(format!("{}workbench",served.base.trim_end_matches("sample"))).await?;
        wait_for(&driver, "return !!window.htmx && !!document.querySelector('#search-status')", "the corpus search page").await?;
        driver.execute("window.__streams = []; const create = htmx.createEventSource; htmx.createEventSource = (url) => { const source = create(url); __streams.push(source); return source; };", vec![]).await?;
        for (id, view, message) in [("missing-stream", None, "Request not found"), ("abandoned-stream", Some(&cancelled), "This run was stopped")] {
            let status = lingrep_web::revision_status::project_revision_status(view);
            let html = lingrep_web::templates::StreamContainer { request_id: id, status: &status }.render().unwrap();
            driver.execute("const target = document.querySelector('#search-status'); htmx.trigger(target, 'htmx:beforeCleanupElement', {elt: target}); target.innerHTML = arguments[0]; htmx.process(target);", vec![json!(html)]).await?;
            wait_for(&driver, "return __streams.at(-1)?.readyState === EventSource.CLOSED", "the terminal event stream to close").await?;
            let text = driver.find(By::Id("search-stream")).await?.text().await?;
            assert!(text.contains(message), "{text}");
            assert_eq!(driver.execute("return document.querySelector('#search-stream').dataset.streamFinished", vec![]).await?.json(), &json!("true"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
        assert_eq!(driver.execute("return [__streams.length, document.querySelectorAll('.stream-lost').length]", vec![]).await?.json(), &json!([2, 0]));
        Ok(())
    }.await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn export_links_follow_locale_changes_and_new_result_swaps() -> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let result: WebDriverResult<()> = async {
        driver.goto(format!("{}workbench",served.base.trim_end_matches("sample"))).await?;
        wait_for(&driver, "return !!document.querySelector('[data-corpus-search]') && !!window.htmx", "the search form").await?;
        driver.execute("const pattern = document.querySelector('#corpus-pattern'); pattern.value = 'p := [text=x].'; pattern.dispatchEvent(new Event('input', {bubbles:true})); document.querySelector('[data-corpus-search]').requestSubmit();", vec![]).await?;
        wait_for(&driver, "return document.querySelector('a[data-export-link]')?.href.includes('locale=en')", "English export links").await?;
        driver.find(By::Css("[data-locale-toggle]")).await?.click().await?;
        wait_for(&driver, "return document.querySelector('a[data-export-link]')?.href.includes('locale=ja')", "Japanese export links").await?;
        driver.execute("window.__oldExport = document.querySelector('a[data-export-link]'); document.querySelector('[data-corpus-search]').requestSubmit();", vec![]).await?;
        wait_for(&driver, "return !__oldExport.isConnected && document.querySelector('a[data-export-link]')?.href.includes('locale=ja')", "a Japanese export link after a result swap").await?;
        driver.find(By::Css("[data-locale-toggle]")).await?.click().await?;
        wait_for(&driver, "return document.querySelector('a[data-export-link]')?.href.includes('locale=en')", "restored English export links").await?;
        Ok(())
    }.await;
    driver.quit().await?;
    served.server.abort();
    result
}

async fn hover_lint_warning(driver: &WebDriver) -> WebDriverResult<()> {
    use thirtyfour::error::WebDriverErrorInner;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let marker = driver
            .query(By::Css(".cm-lint-marker-warning"))
            .first()
            .await?;
        match driver
            .action_chain()
            .move_to_element_center(&marker)
            .perform()
            .await
        {
            Err(error)
                if matches!(
                    error.as_inner(),
                    WebDriverErrorInner::StaleElementReference(_)
                ) && std::time::Instant::now() < deadline => {}
            result => return result,
        }
    }
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn workbench_panes_restore_widths_and_keep_a_visible_pane() -> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve_sectioned(true).await;
    let result = async {
        crate::resize(&driver, 1440, 1000).await?;
        driver.goto(format!("{}workbench", served.base.trim_end_matches("sample"))).await?;
        wait_for(&driver, "return !!document.querySelector('.cm-content')", "editor").await?;
        driver.execute("document.querySelector('[data-corpus-search]').requestSubmit()", vec![]).await?;
        wait_for(&driver, "return !!document.querySelector('.kwic-row')", "concordance").await?;
        for (pane, selector) in [("editor", ".query-band"), ("patterns", ".pattern-rail")] {
            let split = driver.find(By::Css(format!("[data-resize={pane}]"))).await?;
            let width = || async { Ok::<_, WebDriverError>(driver.find(By::Css(selector)).await?.rect().await?.width) };
            let start = width().await?;
            split.send_keys(Key::Right).await?;
            let wider = width().await?;
            assert!(wider > start, "{pane}");
            let toggle = driver.find(By::Css(format!("[data-pane={pane}]"))).await?;
            toggle.click().await?;
            assert!(!split.is_displayed().await?);
            toggle.click().await?;
            assert_eq!(width().await?, wider);
        }
        driver.execute(r#"
            const form = document.querySelector('[data-corpus-search]');
            window.previousRail = document.querySelector('.pattern-rail');
            document.querySelector('[data-resize=patterns]').focus();
            form.dataset.liveSubmitting = '';
            form.requestSubmit();
            delete form.dataset.liveSubmitting;
        "#, vec![]).await?;
        wait_for(&driver, "return !previousRail.isConnected && !!document.querySelector('.kwic-row')", "live results").await?;
        observed(&driver, "return document.activeElement.dataset.resize", json!("patterns"), "divider focus after replacement").await?;
        driver.find(By::Css("[data-pane=detail]")).await?.click().await?;
        driver.find(By::Css("[data-pane=patterns]")).await?.click().await?;
        assert!(!driver.find(By::Css("[data-pane=editor]")).await?.is_enabled().await?);
        driver.find(By::Css("[data-pane-reset]")).await?.click().await?;
        crate::resize(&driver, 390, 844).await?;
        observed(&driver, "return [document.querySelectorAll('[data-pane]:checked').length, document.querySelector('.kwic-row').clientWidth>0, document.documentElement.scrollWidth<=innerWidth]", json!([3,true,true]), "stacked panes fit after reset").await
    }.await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn command_summaries_keep_kwic_wide_and_cluster_controls_preserve_focus()
-> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve_sectioned(true).await;
    let result = std::panic::AssertUnwindSafe(async {
        driver.set_window_rect(0, 0, 1440, 1000).await?;
        driver.goto(format!("{}workbench",served.base.trim_end_matches("sample"))).await?;
        wait_for(&driver, "return !!document.querySelector('.cm-lint-marker-warning')", "the unused-fragment warning").await?;
        driver.execute("document.querySelector('input[name=derive_compounds]').checked = false; document.querySelector('[data-corpus-search]').requestSubmit()", vec![]).await?;
        wait_for(&driver, "return !!document.querySelector('.kwic-row') && !!document.querySelector('[data-cli-command]')", "the concordance and its command summary").await?;
        driver.find(By::Css(".kwic-row")).await?.click().await?;
        wait_for(&driver, "return !!document.querySelector('.kwic-inspector-row .hit-detail')", "inline details beside the editor").await?;
        driver.find(By::Css("[data-pane=editor]")).await?.click().await?;
        wait_for(&driver, "return !!document.querySelector('#inspector-dock:not([hidden]) .hit-detail')", "selection survives folding").await?;
        let inspector = driver.execute("const d = document.querySelector('.detail-panel').getBoundingClientRect(); const i = document.querySelector('#inspector-dock').getBoundingClientRect(); return [d.width, i.left >= d.right - 1];", vec![]).await?.json().clone();
        assert!(inspector[0].as_f64().unwrap() > 400.0, "{inspector}");
        assert_eq!(inspector[1], true);
        driver.find(By::Css("#inspector-dock [data-inspector-close]")).await?.click().await?;
        let layout = driver.execute("const r = document.querySelector('.pattern-rail').getBoundingClientRect(); const d = document.querySelector('.detail-panel').getBoundingClientRect(); return {rail:r.toJSON(), detail:d.toJSON(), overflow:document.documentElement.scrollWidth-innerWidth};", vec![]).await?.json().clone();
        assert!(layout["detail"]["x"].as_f64().unwrap() >= layout["rail"]["right"].as_f64().unwrap(), "{layout}");
        assert!(layout["detail"]["width"].as_f64().unwrap() > 800.0, "{layout}");
        assert!(layout["overflow"].as_f64().unwrap() <= 1.0, "{layout}");
        crate::resize(&driver, 390, 900).await?;
        let mobile = driver.execute("return [document.querySelector('.detail-panel').getBoundingClientRect().width, document.documentElement.scrollWidth - innerWidth]", vec![]).await?.json().clone();
        assert!(mobile[0].as_f64().unwrap() > 300.0, "{mobile}");
        assert!(mobile[1].as_f64().unwrap() <= 1.0, "{mobile}");
        crate::resize(&driver, 1440, 1000).await?;
        driver.find(By::Css("[data-detail-tab=clusters]")).await?.click().await?;
        let url = driver.current_url().await?;
        driver.execute("window.__clusterPending = 0; document.body.addEventListener('htmx:beforeRequest', e => { if (e.detail.elt.id === 'section-cluster-distance') { __clusterPending++; e.detail.xhr.addEventListener('loadend', () => __clusterPending--, {once:true}); } });", vec![]).await?;
        driver.execute("window.__oldCluster = document.querySelector('[data-section-analysis]')", vec![]).await?;
        driver.execute("const minimum = document.querySelector('#cluster-minimum'); minimum.value = '2'; minimum.focus();", vec![]).await?;
        driver.find(By::Id("cluster-minimum")).await?.send_keys(Key::Enter).await?;
        wait_for(&driver, "return !__oldCluster.isConnected && document.querySelector('#cluster-minimum')?.value === '2' && __clusterPending === 0 && !document.querySelector('.htmx-settling')", "the minimum-two cluster response").await?;
        let leaves = driver.execute("return [...document.querySelectorAll('[data-section-dendrogram] .dendrogram-label title')].map(e=>e.textContent).sort()", vec![]).await?.json().clone();
        assert_eq!(leaves, json!(["high", "medium"]));
        assert_eq!(driver.current_url().await?, url);
        assert_eq!(driver.execute("return document.activeElement.id", vec![]).await?.json(), &json!("cluster-minimum"));
        driver.execute("window.__oldCluster = document.querySelector('[data-section-analysis]')", vec![]).await?;
        driver.find(By::Id("cluster-minimum")).await?.send_keys(Key::Up).await?;
        wait_for(&driver, "return !__oldCluster.isConnected && document.querySelector('#cluster-minimum')?.value === '3' && __clusterPending === 0 && !document.querySelector('.htmx-settling')", "the ArrowUp cluster response").await?;
        assert_eq!(driver.current_url().await?, url);
        assert_eq!(driver.execute("return document.activeElement.id", vec![]).await?.json(), &json!("cluster-minimum"));
        let note = driver.find(By::Css("[data-cluster-below-minimum]")).await?.text().await?;
        assert!(note.starts_with("2 patterns"), "{note}");
        driver.execute("const method=document.querySelector('#cluster-method'); method.value='hdbscan'; method.dispatchEvent(new Event('change',{bubbles:true}));",vec![]).await?;
        wait_for(&driver, "return document.querySelector('#cluster-size') && !document.querySelector('.section-dendrogram') && document.querySelector('[data-density]') && document.querySelector('#cluster-minimum').value==='3' && !document.querySelector('.htmx-settling')", "HDBSCAN replaces the trees and preserves the pattern filter").await?;
        let selection = driver.find(By::Id("cluster-selection")).await?;
        thirtyfour::components::SelectElement::new(&selection).await?.select_by_value("true").await?;
        wait_for(&driver, "return document.querySelector('.section-scope-form input[name=leaf]')?.value==='true' && __clusterPending===0", "leaf selection persists across section changes").await?;
        driver.find(By::Css("[data-detail-tab=stylometry]")).await?.click().await?;
        let mode = driver.find(By::Css(".stylometry select[name=mode]")).await?;
        thirtyfour::components::SelectElement::new(&mode).await?.select_by_value("measures").await?;
        driver.find(By::Css(".stylometry button[type=submit]")).await?.click().await?;
        wait_for(&driver, "return !!document.querySelector('#style-report .alert-note[role=note][data-i18n=\"style.missing\"]')", "missing LX measures appear as a note").await?;
        wait_for(&driver, "return document.querySelector('#style-report [data-i18n=\"style.dispersion\"]') && document.querySelector('#style-report tbody td:last-child')?.textContent === '0.0000'", "one work has no cross-document dispersion").await?;
        driver.execute("const bar = document.querySelector('[data-editor-collapsed-bar]'); if (!bar.hidden) bar.click();", vec![]).await?;
        hover_lint_warning(&driver).await?;
        wait_for(&driver, "return document.querySelector('.cm-tooltip-lint')?.textContent.includes('A fragment is never referenced.')", "the English lint diagnostic").await?;
        driver.find(By::Css("[data-locale-toggle]")).await?.click().await?;
        wait_for(&driver, "return document.documentElement.lang === 'ja' && !!document.querySelector('.cm-lint-marker-warning')", "the Japanese lint marker").await?;
        hover_lint_warning(&driver).await?;
        wait_for(&driver, "return document.querySelector('.cm-tooltip-lint')?.textContent.includes('参照されていない fragment')", "the Japanese lint diagnostic").await?;
        Ok::<(), thirtyfour::error::WebDriverError>(())
    }).catch_unwind().await;
    driver.quit().await?;
    served.server.abort();
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn pattern_metadata_categories_preserve_controls_and_exact_section_counts()
-> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve_sectioned(true).await;
    let result = std::panic::AssertUnwindSafe(async {
        driver.goto(format!("{}workbench", served.base.trim_end_matches("sample"))).await?;
        wait_for(&driver, "return document.readyState==='complete' && !!window.htmx && !document.querySelector('.htmx-settling') && !!document.querySelector('form[data-corpus-search]')", "the workbench search form").await?;
        driver.execute("const editor=document.querySelector('#corpus-pattern');editor.value='aspect: \"perfect\"\\npattern a := [text=HIT].\\naspect: \"perfect\"\\npattern b := [text=HIT].\\naspect: \"progressive\"\\npattern c := [text=OTHER].\\npattern missing := [text=rare].';editor.dispatchEvent(new Event('input',{bubbles:true}));HTMLFormElement.prototype.requestSubmit.call(document.querySelector('form[data-corpus-search]'));", vec![]).await?;
        wait_for(&driver, "return !document.querySelector('.htmx-settling') && !!document.querySelector('.section-scope-form select[name=group_patterns_by] option[value=aspect]')", "metadata controls after the search").await?;
        driver.find(By::Css("[data-detail-tab=clusters]")).await?.click().await?;
        assert!(driver.find(By::Css("#comparison-section-control summary")).await?.is_displayed().await?);
        driver.execute("window.__oldMetadata=document.querySelector('#section-analysis');document.querySelector('.section-scope-form select[name=group_patterns_by]').value='aspect';HTMLFormElement.prototype.requestSubmit.call(document.querySelector('form.section-scope-form'));", vec![]).await?;
        wait_for(&driver, "return !document.querySelector('.htmx-settling') && !!window.__oldMetadata && !window.__oldMetadata.isConnected && document.querySelector('.section-scope-form select[name=group_patterns_by]')?.value==='aspect'", "the category projection").await?;
        assert!(driver.find(By::Css("#comparison-section-control summary")).await?.text().await?.contains("aspect"));
        driver.find(By::Css("[data-detail-tab=sections]")).await?.click().await?;
        let rows = driver.execute("return [...document.querySelectorAll('.section-comparison-band > .section-comparison-scroll tbody tr')].map(row=>[row.querySelector('th').textContent.trim(),[...row.querySelectorAll('td')].map(cell=>Number(cell.dataset.count))])", vec![]).await?.json().clone();
        assert_eq!(rows, json!([["perfect",[4,4]],["progressive",[2,0]]]));
        assert_eq!(driver.execute("return document.querySelector('[data-pattern-metadata-omitted]').dataset.patternMetadataOmitted",vec![]).await?.json(), &json!("1"));
        driver.execute("window.__oldMetadata=document.querySelector('#section-analysis');document.querySelector('select[name=contrast_reference]').value='introduction';document.querySelector('select[name=contrast_comparison]').value='methods';document.querySelector('select[name=contrast_comparison]').dispatchEvent(new Event('change',{bubbles:true}));", vec![]).await?;
        wait_for(&driver, "return !document.querySelector('.htmx-settling') && !!window.__oldMetadata && !window.__oldMetadata.isConnected && !!document.querySelector('[data-section-contrast] tbody tr')", "the category contrast").await?;
        assert_eq!(driver.execute("return document.querySelector('.section-scope-form select[name=group_patterns_by]').value",vec![]).await?.json(), &json!("aspect"));
        let leaves = driver.execute("return [...document.querySelectorAll('[data-section-dendrogram] .dendrogram-label title')].map(node=>node.textContent).sort()",vec![]).await?.json().clone();
        assert_eq!(leaves,json!(["perfect","progressive"]));
        driver.execute("window.__oldMetadata=document.querySelector('#section-analysis');document.querySelector('.section-scope-form select[name=pattern_filter]').value='aspect=perfect';HTMLFormElement.prototype.requestSubmit.call(document.querySelector('form.section-scope-form'));", vec![]).await?;
        wait_for(&driver, "return !document.querySelector('.htmx-settling') && !!window.__oldMetadata && !window.__oldMetadata.isConnected && document.querySelector('.section-scope-form select[name=pattern_filter]')?.value==='aspect=perfect'", "the filtered category").await?;
        assert_eq!(driver.execute("return document.querySelector('[data-pattern-metadata-omitted]').dataset.patternMetadataOmitted",vec![]).await?.json(), &json!("2"));
        assert_eq!(driver.execute("return document.querySelectorAll('.section-comparison-band > .section-comparison-scroll tbody tr').length",vec![]).await?.json(), &json!(1));
        driver.execute("document.querySelector('#section-analysis .corpus-analysis-scope').open=true",vec![]).await?;
        for width in [1440,390] {
            crate::resize(&driver, width, 1000).await?;
            let overflow=driver.execute("return document.documentElement.scrollWidth-innerWidth",vec![]).await?.json().as_i64().unwrap();
            assert!(overflow<=1,"metadata controls overflow at {width}: {overflow}");
        }
        Ok::<(),thirtyfour::error::WebDriverError>(())
    }).catch_unwind().await;
    driver.quit().await?;
    served.server.abort();
    match result {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn workbench_checks_fragment_examples_and_jumps_to_the_checked_source() -> WebDriverResult<()>
{
    let driver = driver().await?;
    let served = serve().await;
    let result: WebDriverResult<()> = async {
        driver.goto(format!("{}workbench", served.base.trim_end_matches("sample"))).await?;
        wait_for(
            &driver,
            "return document.querySelector('[data-editor-outline-open]')?.hidden === false",
            "the Analysis tools editor",
        )
        .await?;
        driver
            .execute(
                "const field = document.querySelector('#corpus-pattern'); field.value = arguments[0];                  field.dispatchEvent(new Event('input', {bubbles:true}));                  document.querySelector('#inline-sample-analyzer').value = 'vibrato';                  document.querySelector('[data-editor-outline-open]').click();                  const choices = document.querySelector('[data-outline-choices]');                  choices.value = 'helper · fragment'; choices.dispatchEvent(new Event('change'));                  document.querySelector('[data-outline-check-examples]').click();",
                vec![json!("examples: [\"犬\"]\nfragment helper := [text=猫].\npattern p := @helper.\n")],
            )
            .await?;
        let jump = "document.querySelector('[data-why-not-source-start]')";
        wait_for(&driver, &format!("return !!{jump}"), "the failed fragment claim").await?;
        observed(
            &driver,
            "return document.querySelector('.sample-claims-summary').dataset.i18nArgs",
            json!("{\"failed\": 1, \"checked\": 1}"),
            "the fragment example was checked",
        )
        .await?;
        driver.execute(format!("{jump}.click();"), vec![]).await?;
        wait_for(
            &driver,
            "return window.getSelection().toString() === '[text=猫]'",
            "the failing expression selected",
        )
        .await?;
        driver
            .execute(
                format!(
                    "const input = document.querySelector('#corpus-pattern');                      input.value = input.value.replace('pattern p', 'pattern q');                      input.dispatchEvent(new Event('input', {{bubbles:true}})); {jump}.click();"
                ),
                vec![],
            )
            .await?;
        wait_for(&driver, &format!("return {jump}?.disabled"), "stale jump refused").await?;
        observed(&driver, "return !document.querySelector('[data-sample-stale]').hidden", json!(true), "previous example labelled").await?;
        driver.execute("const text = document.querySelector('[data-inline-sample-text]'); text.value = ''; text.dispatchEvent(new Event('input', {bubbles:true}));", vec![]).await?;
        observed(&driver, "return document.querySelector('#inline-sample-results').childElementCount", json!(0), "clearing the sample clears results").await?;
        Ok(())
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn editor_applies_punctuation_fixes_and_renames_bundles_in_one_undo() -> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let result: WebDriverResult<()> = async {
        driver.goto(format!("{}workbench", served.base.trim_end_matches("sample"))).await?;
        wait_for(
            &driver,
            "return document.querySelector('[data-editor-outline-open]')?.hidden === false",
            "the Analysis tools editor",
        )
        .await?;
        let set = "const field = document.querySelector('#corpus-pattern'); field.value = arguments[0];                    field.dispatchEvent(new Event('input', {bubbles:true}));";
        driver.execute(set, vec![json!("猫 := [text=猫]　[text=犬].\n")]).await?;
        wait_for(&driver, "return !!document.querySelector('[data-apply-diagnostic-fix]')", "the punctuation fix action").await?;
        driver.find(By::Css("[data-apply-diagnostic-fix]")).await?.click().await?;
        observed(
            &driver,
            "return document.querySelector('#corpus-pattern').value",
            json!("猫 := [text=猫] [text=犬].\n"),
            "only the full-width space was replaced",
        )
        .await?;
        let before = "bundle shared\n  layer: \"S1\"\nend\nuse @shared\na := 猫.\nuse @shared\nb := 犬.\nshared := 鳥.\n";
        driver.execute(set, vec![json!(before)]).await?;
        driver.find(By::Css("[data-editor-outline-open]")).await?.click().await?;
        driver.find(By::Css("[data-outline-rename]")).await?.click().await?;
        let name = driver.find(By::Css("[data-outline-new-name]")).await?;
        name.send_keys(crate::MOD + "a").await?;
        name.send_keys("reused").await?;
        driver.find(By::Css("[data-outline-apply-rename]")).await?.click().await?;
        observed(
            &driver,
            "return document.querySelector('#corpus-pattern').value",
            json!(before.replace("bundle shared", "bundle reused").replace("@shared", "@reused")),
            "the bundle and its two uses changed",
        )
        .await?;
        driver.find(By::Css(".cm-content")).await?.send_keys(crate::MOD + "z").await?;
        observed(
            &driver,
            "return document.querySelector('#corpus-pattern').value",
            json!(before),
            "one undo restores the declaration and both uses",
        )
        .await?;
        let incomplete = before.replace("b := 犬.", "b := [text=犬");
        driver.execute(set, vec![json!(incomplete)]).await?;
        driver.find(By::Css("[data-editor-outline-open]")).await?.click().await?;
        driver.find(By::Css("[data-outline-rename]")).await?.click().await?;
        observed(
            &driver,
            "return document.querySelector('[data-outline-apply-rename]').disabled",
            json!(true),
            "an incomplete syntax tree cannot drive a rename",
        )
        .await
    }
    .await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn editor_lint_preserves_source_and_rewrites_undo_individually() -> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve().await;
    let result: WebDriverResult<()> = async {
        driver.goto(&served.base).await?;
        wait_for(&driver, CHECKED, "the editor's first check").await?;
        let source = "猫:=[text=猫] [upos=VERB & lemma=する].";
        driver.execute("const field = document.querySelector('#sample-pattern'); field.value = arguments[0]; field.dispatchEvent(new Event('input', {bubbles:true}));", vec![json!(source)]).await?;
        driver.find(By::Css(".pattern-editor-tools input")).await?.click().await?;
        wait_for(&driver, "return !!document.querySelector('.cm-lintRange-warning')", "the simplification warning").await?;
        let value = "return document.querySelector('#sample-pattern').value";
        observed(&driver, value, json!(source), "lint preserves the draft").await?;
        let simplified = "猫 := 猫 [upos=VERB & lemma=する].\n";
        driver.find(By::Css(".pattern-editor-tools [data-mode=simplify]")).await?.click().await?;
        wait_for(&driver, "return !!document.querySelector('.pattern-preview[open]')", "preview before cancellation").await?;
        driver.find(By::Css(".pattern-preview button")).await?.send_keys(Key::Escape).await?;
        wait_for(&driver, "return !document.querySelector('.pattern-preview')", "dismissed preview").await?;
        observed(&driver, value, json!(source), "Escape preserves the draft").await?;
        for (mode, expected) in [("simplify", simplified), ("normalize", "猫 := 猫 [lemma=する & upos=VERB].\n")] {
            driver.find(By::Css(format!(".pattern-editor-tools [data-mode='{mode}']"))).await?.click().await?;
            wait_for(&driver, "return !!document.querySelector('.pattern-preview[open]')", "rewrite preview").await?;
            observed(&driver, "return document.querySelector('.pattern-preview pre:last-of-type').textContent", json!(expected), "preview matches the proposed source").await?;
            driver.find(By::Css(".pattern-preview [data-apply]")).await?.click().await?;
            wait_for(&driver, &format!("{value} === {}", json!(expected)), mode).await?;
        }
        driver.find(By::Css(".cm-content")).await?.send_keys(crate::MOD + "z").await?;
        observed(&driver, value, json!(simplified), "undo only normalization").await
    }.await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn live_workbench_waits_for_composition_and_keeps_the_editor_focused() -> WebDriverResult<()>
{
    let driver = driver().await?;
    let served = serve_sectioned(true).await;
    let result: WebDriverResult<()> = async {
        driver.goto(format!("{}workbench", served.base.trim_end_matches("sample"))).await?;
        wait_for(&driver, "return !!document.querySelector('#corpus-editor .cm-content')", "editor").await?;
        driver.execute(r#"
          window.editor = document.querySelector('#corpus-editor .cm-content');
          window.posts = [];
          const field = document.querySelector('#corpus-pattern');
          window.edit = source => {
              field.value = source;
              field.dispatchEvent(new Event('input', {bubbles:true}));
          };
          field.addEventListener('pattern:valid', e => window.checked = e.detail.source);
          field.form.addEventListener('htmx:beforeRequest', e => {
              if (e.detail.elt === field.form) posts.push(field.value);
          });
          editor.focus();
          window.editorTop = editor.getBoundingClientRect().top;
          editor.dispatchEvent(new CompositionEvent('compositionstart', {bubbles:true}));
          edit('p := [text=OTHER].');
          edit('p := [text=HIT].');
        "#, vec![]).await?;
        wait_for(&driver, "return window.checked === 'p := [text=HIT].'", "checked draft").await?;
        observed(&driver, "return posts", json!([]), "no search during composition").await?;
        driver.execute("editor.dispatchEvent(new CompositionEvent('compositionend', {bubbles:true}))", vec![]).await?;
        wait_for(&driver, "return !!document.querySelector('#pattern-rows tr[data-exact-total=\"4\"]')", "live matches").await?;
        wait_for(&driver, "return !!document.querySelector('.kwic-row')", "loaded lines").await?;
        two_frames(&driver).await?;
        observed(&driver, "return Math.abs(editor.getBoundingClientRect().top - editorTop) < 2", json!(true), "stationary editor").await?;
        observed(&driver, "return document.activeElement === editor", json!(true), "focus after search").await?;
        driver.execute("window.checked = null; document.querySelector('[data-live-search]').focus();", vec![]).await?;
        wait_for(&driver, "return !!window.checked", "blur check").await?;
        observed(&driver, "return document.querySelector('#corpus-pattern').value", json!("p := [text=HIT]."), "inspecting results leaves the draft untouched").await?;
        observed(&driver, r#"
          const live = document.querySelector('[data-live-search]');
          live.click();
          const stale = () => !!document.querySelector('#results-stale [data-key-draft]');
          if (stale()) return "initial";
          for (const input of document.querySelectorAll('[data-run-options] [name]:enabled')) {
            const initial = input.value;
            const toggle = () => {
              if (input.type === 'checkbox') input.checked = !input.checked;
              else input.value = input.value === initial ? [...input.options].find(o => o.value !== initial).value : initial;
              input.dispatchEvent(new Event('change', {bubbles:true}));
            };
            toggle();
            if (!stale()) return input.name;
            toggle();
            if (stale()) return input.name;
          }
          return null;
        "#, json!(null), "paused options mark and restore the displayed run").await?;
        driver.execute("editor.focus(); edit('p := [');", vec![]).await?;
        wait_for(&driver, "return !!document.querySelector('#results-stale .stale-notice')", "previous results marked").await?;
        driver.execute("edit('p := [text=OTHER].');", vec![]).await?;
        wait_for(&driver, "return window.checked === 'p := [text=OTHER].'", "paused draft").await?;
        observed(&driver, "return posts", json!(["p := [text=HIT]."]), "only the final valid live edit").await?;
        driver.execute("editor.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',ctrlKey:true,bubbles:true}))", vec![]).await?;
        wait_for(&driver, "return !!document.querySelector('#pattern-rows tr[data-exact-total=\"2\"]')", "manual matches").await?;
        observed(&driver, "return editor.offsetHeight > 0", json!(true), "manual search keeps editor open").await?;
        driver.execute("editor.focus(); edit('p := [text=rare].');", vec![]).await?;
        wait_for(&driver, "return window.checked === 'p := [text=rare].'", "valid paused edit").await?;
        driver.find(By::Css("[data-live-search]")).await?.click().await?;
        wait_for(&driver, "return !!document.querySelector('#pattern-rows tr[data-exact-total=\"1\"]')", "resumed search").await?;
        observed(&driver, "return posts.slice(2)", json!(["p := [text=rare]."]), "resuming posts the untouched draft once").await?;
        driver.execute("document.querySelector('[name=document_reach]').click()", vec![]).await?;
        wait_for(&driver, "return posts.length === 4", "changing an option reruns the live search").await?;
        Ok(())
    }.await;
    driver.quit().await?;
    served.server.abort();
    result
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn density_cuts_include_tied_merges_and_the_last_member() -> WebDriverResult<()> {
    let driver = driver().await?;
    let served = serve_sectioned(true).await;
    driver
        .goto(format!(
            "{}workbench",
            served.base.trim_end_matches("sample")
        ))
        .await?;
    let groups = driver.execute(r#"
        const tree = document.createElement('density-tree');
        tree.dataset.tree = JSON.stringify({
            names:['a','b','c','d'], features:['x'], values:[[1],[2],[3],[4]],
            fit:{size:2, links:[[0,1,.1],[2,3,.1],[0,2,.31595954768625434]],
                 branches:[[4,5,.31595954768625434],[4,6,.31595954768625434],[5,0,.1],[5,1,.1],[6,2,.1],[6,3,.1]],
                 selected:[5,6], persistence:[.21595954768625434,.21595954768625434]}
        });
        document.body.append(tree);
        const slider = tree.querySelector('input');
        return [0,1,2].map(i => {
            slider.value = i;
            slider.dispatchEvent(new Event('input'));
            return [...tree.querySelectorAll('.density-partition button:enabled')].map(button => {
                button.click();
                return button.textContent.split(' ')[0] + ' ' + tree.querySelector('.density-info > div').textContent;
            });
        });
    "#, vec![]).await?;
    driver.quit().await?;
    assert_eq!(
        groups.json(),
        &json!([
            ["Noise a · b · c · d"],
            ["1 a · b", "2 c · d"],
            ["1 a · b · c · d"]
        ])
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires a browser and WebDriver"]
async fn correspondence_highlights_one_point_even_at_identical_coordinates() -> WebDriverResult<()>
{
    let driver = driver().await?;
    let served = serve_sectioned(true).await;
    driver
        .goto(format!(
            "{}workbench",
            served.base.trim_end_matches("sample")
        ))
        .await?;
    let states = driver.execute(r#"
        const figure = document.createElement('figure');
        figure.innerHTML = '<output></output><svg class="correspondence-plot">' +
            ['913','915'].map(label => `<g role="button" tabindex="-1" aria-label="${label}"><circle cx="10" cy="10" r="3"/><text>${label}</text></g>`).join('') + '</svg>';
        document.body.append(figure);
        const [first, second] = figure.querySelectorAll('g');
        const state = () => [figure.querySelector('output').textContent,
            ...Array.from(figure.querySelectorAll('g.active'), g => g.getAttribute('aria-label'))];
        first.querySelector('text').dispatchEvent(new PointerEvent('pointerover', {bubbles:true}));
        const hover = state();
        first.focus();
        first.dispatchEvent(new KeyboardEvent('keydown', {key:'ArrowRight',bubbles:true}));
        const next = state();
        second.blur();
        return [hover, next, state()];
    "#, vec![]).await?;
    driver.quit().await?;
    assert_eq!(
        states.json(),
        &json!([["913", "913"], ["915", "915"], [""]])
    );
    Ok(())
}
