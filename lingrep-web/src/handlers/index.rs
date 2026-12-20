use crate::snapshot::CompoundLength;
use askama::Template;
use axum::{
    Router,
    extract::{RawQuery, State},
    response::Html,
    routing::get,
};
use lingrep_core::fsm::policy_program::Overlaps;
use lingrep_corpus::word_vectors::VectorTable;

use crate::{
    corpus_context::{CorpusContextState, CorpusContextView, UNNAMED_CORPUS, slot_context_view},
    corpus_set::CorpusName,
    permalink::{self, MAX_REQUEST_TARGET_LEN, WIRE_VERSION},
    revision::WorkbenchId,
    snapshot::CompoundCategory,
    state::RequestStore,
    templates::{CorpusOption, IndexPage, LinkBanner, LinkNotice, RunControls},
};

const NOTICE_UNREADABLE: LinkNotice = LinkNotice {
    text: "This shared link could not be read, so the default pattern is shown.",
    key: "notice.unreadable",
};
const NOTICE_VECTOR_TABLE_CHANGED: LinkNotice = LinkNotice {
    text: "This question requires a different word-vector table. Its source is available to edit.",
    key: "notice.vector_table_changed",
};
const NOTICE_CORPUS_LOADING: LinkNotice = LinkNotice {
    text: "The corpus is still loading, so the pattern was seeded but not run automatically.",
    key: "notice.corpus_loading",
};
/// Omits a selector remedy because single-corpus servers render no selector.
const NOTICE_UNKNOWN_CORPUS: LinkNotice = LinkNotice {
    text: "This link is for a corpus this server does not have, so the pattern was seeded but not run.",
    key: "notice.unknown_corpus",
};
const NOTICE_CORPUS_UNAVAILABLE: LinkNotice = LinkNotice {
    text: "The corpus is unavailable, so the pattern was seeded but not run.",
    key: "notice.corpus_unavailable",
};

pub fn routes() -> Router<RequestStore> {
    Router::new()
        .route("/", get(question_page))
        .route("/workbench", get(index_page))
}

/// A parsed shared-link target.
///
/// `corpus_key` (`k`) selects the target corpus; `corpus` (`c`) optionally
/// asserts its content identity digest and is omitted for lazily built corpora
/// that have no identity yet.
pub struct WireParams<'a> {
    pub search_scope: Option<crate::search_scope::SearchScope>,
    pub version: &'a str,
    pub query: &'a str,
    pub corpus_key: &'a str,
    pub corpus: Option<&'a str>,
    pub vectors: Option<blake3::Hash>,
    /// Per-pattern retention from the link (`r`), mapped onto the server's
    /// offers at landing.
    pub retained: Option<usize>,
    /// Absent run-option link keys (`d`, `g`, `n`, `p`, `o`) retain the page
    /// defaults.
    pub run_controls: RunControls,
}

/// Maximum decimal digits accepted for `r` to prevent parse overflow and
/// oversized targets.
const MAX_RETAINED_DIGITS: usize = 7;

fn parse_wire(raw: &str) -> Option<WireParams<'_>> {
    if raw.len().checked_add(2)? > MAX_REQUEST_TARGET_LEN {
        return None;
    }
    let mut version = None;
    let mut query = None;
    let mut corpus_key = None;
    let mut corpus = None;
    let mut vectors = None;
    let mut retained = None;
    let mut search_scope = None;
    let mut derive_compounds = None;
    let mut compound_category = None;
    let mut compound_length = None;
    let mut document_reach = None;
    let mut policy_drops = None;
    let mut overlaps = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        let slot = match key {
            "v" => &mut version,
            "q" => &mut query,
            "k" => &mut corpus_key,
            "c" => &mut corpus,
            "w" => &mut vectors,
            "r" => &mut retained,
            "s" => &mut search_scope,
            "d" => &mut derive_compounds,
            "g" => &mut compound_category,
            "l" => &mut compound_length,
            "n" => &mut document_reach,
            "p" => &mut policy_drops,
            "o" => &mut overlaps,
            _ => return None,
        };
        if value.is_empty() || slot.replace(value).is_some() {
            return None;
        }
    }
    let retained = match retained {
        None => None,
        Some(digits) => {
            if digits.len() > MAX_RETAINED_DIGITS
                || !digits.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            let value = digits.parse::<usize>().ok()?;
            if value == 0 {
                return None;
            }
            Some(value)
        }
    };
    let search_scope = match search_scope {
        None => None,
        Some(encoded) => {
            let values =
                serde_urlencoded::from_str::<Vec<(String, String)>>(&format!("s={encoded}"))
                    .ok()?;
            Some(crate::search_scope::SearchScope::parse(Some(values.first()?.1.as_str())).ok()?)
        }
    };
    let changed = |value: Option<&str>, emitted: &str| match value {
        None => Some(false),
        Some(value) => (value == emitted).then_some(true),
    };
    let run_controls = RunControls {
        derive_compounds: !changed(derive_compounds, "0")?,
        compound_length: match compound_length {
            None => CompoundLength::All,
            Some("2") => CompoundLength::Pairs,
            Some("3") => CompoundLength::ThroughThree,
            _ => return None,
        },
        compound_category: if changed(compound_category, "source")? {
            CompoundCategory::SourceCategories
        } else {
            CompoundCategory::Compound
        },
        document_reach: !changed(document_reach, "0")?,
        policy_drops: changed(policy_drops, "1")?,
        overlaps: match overlaps {
            None => Overlaps::Catalog,
            Some(value) => {
                let overlaps = crate::snapshot::overlaps_of_form(Some(value));
                if overlaps == Overlaps::Catalog {
                    return None;
                }
                overlaps
            }
        },
    };
    let params = WireParams {
        search_scope,
        vectors: match vectors {
            Some(hex) => Some(blake3::Hash::from_hex(hex).ok()?),
            None => None,
        },
        version: version?,
        query: query?,
        corpus_key: corpus_key?,
        corpus,
        retained,
        run_controls,
    };
    if params.version != WIRE_VERSION {
        return None;
    }
    if !params
        .query
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return None;
    }
    // Use `CorpusName::parse` rather than `parse_declared` because `k=default`
    // is valid on the wire.
    if CorpusName::parse(params.corpus_key).is_err() {
        return None;
    }
    if let Some(digest) = params.corpus
        && (digest.len() != 12
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    {
        return None;
    }
    Some(params)
}

/// Test-only re-export of the shared-link wire parser.
#[cfg(any(test, feature = "testing"))]
pub fn parse_wire_for_test(raw: &str) -> Option<WireParams<'_>> {
    parse_wire(raw)
}

enum Target<'a> {
    Bare,
    Unreadable,
    Link(WireParams<'a>),
}

fn parse_target(raw: Option<&str>) -> Target<'_> {
    match raw.filter(|raw| !raw.is_empty()) {
        None => Target::Bare,
        Some(raw) => parse_wire(raw).map_or(Target::Unreadable, Target::Link),
    }
}

struct Landing {
    search_scope: Option<crate::search_scope::SearchScope>,
    seed_pattern: String,
    auto_run: bool,
    /// True when a shared link is queued to run once the preparing corpus
    /// becomes ready; mutually exclusive with `auto_run`.
    run_when_ready: bool,
    link_banner: Option<LinkBanner>,
    link_notice: Option<LinkNotice>,
    retained: Option<usize>,
    run_controls: RunControls,
}

/// Corpus readiness derived from the rendered `CorpusContextView` so the
/// landing notice matches the context panel.
enum Readiness<'a> {
    /// Content identity digest of a ready corpus.
    Ready(&'a str),
    Preparing,
    Failed,
}

impl<'a> Readiness<'a> {
    fn of(context: &'a CorpusContextView) -> Self {
        match &context.state {
            CorpusContextState::Ready {
                identity_digest, ..
            }
            | CorpusContextState::DetailsUnavailable {
                identity_digest, ..
            }
            | CorpusContextState::SentenceOnly {
                identity_digest, ..
            } => Self::Ready(identity_digest),
            CorpusContextState::Preparing { .. } => Self::Preparing,
            CorpusContextState::Failed => Self::Failed,
        }
    }
}

fn interpret(target: &Target<'_>, default_pattern: &str, readiness: &Readiness<'_>) -> Landing {
    let fallback = |link_notice| Landing {
        search_scope: Default::default(),
        seed_pattern: default_pattern.to_string(),
        auto_run: false,
        run_when_ready: false,
        link_banner: None,
        link_notice,
        retained: None,
        run_controls: RunControls::default(),
    };

    let params = match target {
        Target::Bare => return fallback(None),
        Target::Unreadable => return fallback(Some(NOTICE_UNREADABLE)),
        Target::Link(params) => params,
    };
    let Ok(seed_pattern) = permalink::decode(params.query) else {
        return fallback(Some(NOTICE_UNREADABLE));
    };
    let run = Landing {
        search_scope: params.search_scope.clone(),
        seed_pattern,
        auto_run: true,
        run_when_ready: false,
        link_banner: None,
        link_notice: None,
        retained: params.retained,
        run_controls: params.run_controls,
    };
    if let Some(pin) = params.vectors
        && crate::patterns::word_vectors().map(VectorTable::digest) != Some(pin)
    {
        return Landing {
            auto_run: false,
            link_notice: Some(NOTICE_VECTOR_TABLE_CHANGED),
            ..run
        };
    }
    match (readiness, params.corpus) {
        (Readiness::Ready(_), None) => run,
        (Readiness::Ready(live), Some(link)) if link == *live => run,
        (Readiness::Ready(live), Some(link)) => Landing {
            auto_run: false,
            link_banner: Some(LinkBanner {
                link_digest: link.to_string(),
                live_digest: (*live).to_string(),
            }),
            ..run
        },
        (Readiness::Preparing, _) => Landing {
            auto_run: false,
            run_when_ready: true,
            link_notice: Some(NOTICE_CORPUS_LOADING),
            ..run
        },
        (Readiness::Failed, _) => Landing {
            auto_run: false,
            link_notice: Some(NOTICE_CORPUS_UNAVAILABLE),
            ..run
        },
    }
}

#[allow(clippy::result_large_err)]
async fn question_page(
    State(store): State<RequestStore>,
    RawQuery(raw): RawQuery,
) -> Result<Html<String>, axum::response::Response> {
    let target = parse_target(raw.as_deref());
    if let Target::Link(params) = &target {
        let scope_supported = params
            .search_scope
            .as_ref()
            .is_none_or(crate::search_scope::SearchScope::selects_every_section);
        if params.run_controls.policy_drops
            || !params.run_controls.document_reach
            || params.run_controls.compound_length != CompoundLength::All
            || params.run_controls.compound_category != CompoundCategory::Compound
            || params.run_controls.overlaps != Overlaps::Catalog
            || !scope_supported
        {
            return Ok(index_page(State(store), RawQuery(raw)).await);
        }
    }
    let selected_key = match &target {
        Target::Link(params) => Some(params.corpus_key),
        _ => None,
    };
    let Some(slot) = store.corpora.resolve(selected_key) else {
        return Ok(index_page(State(store), RawQuery(raw)).await);
    };
    slot.runtime.start_or_observe().await;
    let ready = slot.runtime.ready().await;
    let digest = ready
        .as_ref()
        .map(|ready| crate::corpus_context::identity_digest(&ready.identity));
    let readiness = match digest.as_deref() {
        Some(digest) => Readiness::Ready(digest),
        None => match &*slot.runtime.readiness().borrow() {
            crate::corpus_runtime::CacheReadiness::Failed { .. } => Readiness::Failed,
            _ => Readiness::Preparing,
        },
    };
    let landing = interpret(&target, &store.default_pattern, &readiness);
    let asserted = matches!(&target,Target::Link(params) if params.corpus.is_some());
    if landing.link_banner.is_some() || (asserted && ready.is_none()) {
        return Ok(index_page(State(store), RawQuery(raw)).await);
    }
    let mut seed = serde_json::json!({
        "source":landing.seed_pattern,"corpus":slot.name.as_str(),
        "raw":landing.search_scope.as_ref().and_then(|scope|scope.clause()).unwrap_or(""),
        "run":if landing.auto_run||landing.run_when_ready{"1"}else{"0"},
    });
    if let Some(document) = landing
        .search_scope
        .as_ref()
        .and_then(crate::search_scope::SearchScope::document)
    {
        seed["document"] = document.to_string().into();
    }
    if let Target::Link(params) = &target
        && let Some(pin) = params.vectors
    {
        seed["vectors_blake3"] = pin.to_string().into();
    }
    if let Some(ready) = ready {
        seed["analysis"] = ready.identity.as_str().into();
    }
    if !matches!(target, Target::Link(_)) {
        let source = landing.seed_pattern.clone();
        match store
            .coordinators
            .pattern_task(move || crate::patterns::default_question_definition(&source))
            .await
        {
            Ok(Some(pattern)) => seed["pattern"] = pattern.into(),
            Ok(None) => {}
            Err(error) => return Err(super::pattern_task_error(error)),
        }
    }
    if let Some(lines) = landing.retained {
        seed["lines"] = lines.to_string().into();
    }
    if let Some(notice) = landing.link_notice {
        seed["notice"] = notice.text.into();
    }
    Ok(crate::question_assets::page(
        seed,
        !store.frequency.is_empty(),
    ))
}

pub async fn index_page(
    State(store): State<RequestStore>,
    RawQuery(raw): RawQuery,
) -> Html<String> {
    let target = parse_target(raw.as_deref());
    let selected_key = match &target {
        Target::Link(params) => Some(params.corpus_key),
        Target::Bare | Target::Unreadable => None,
    };
    let Some(slot) = store.corpora.resolve(selected_key) else {
        return unknown_corpus_page(&store, &target);
    };
    // Trigger lazy initialization for an idle slot (idempotent once building or ready).
    slot.runtime.start_or_observe().await;
    let corpus_context = slot_context_view(slot).await;
    let landing = interpret(
        &target,
        &store.default_pattern,
        &Readiness::of(&corpus_context),
    );
    render_index(&store, landing, corpus_context)
}

/// Renders a landing page with `UNNAMED_CORPUS` so an undeclared key does not
/// reveal server configuration or filesystem paths.
fn unknown_corpus_page(store: &RequestStore, target: &Target<'_>) -> Html<String> {
    let (decoded, retained, run_controls) = match target {
        Target::Link(params) => (
            permalink::decode(params.query).ok(),
            params.retained,
            params.run_controls,
        ),
        Target::Bare | Target::Unreadable => (None, None, RunControls::default()),
    };
    let (seed_pattern, link_notice) = decoded.map_or_else(
        || (store.default_pattern.to_string(), NOTICE_UNREADABLE),
        |pattern| (pattern, NOTICE_UNKNOWN_CORPUS),
    );
    let landing = Landing {
        search_scope: match target {
            Target::Link(params) => params.search_scope.clone(),
            _ => Default::default(),
        },
        seed_pattern,
        auto_run: false,
        run_when_ready: false,
        link_banner: None,
        link_notice: Some(link_notice),
        retained,
        run_controls,
    };
    render_index(
        store,
        landing,
        CorpusContextView::failed(UNNAMED_CORPUS.to_owned()),
    )
}

fn render_index(
    store: &RequestStore,
    landing: Landing,
    corpus_context: CorpusContextView,
) -> Html<String> {
    let retained_options = crate::state::retention_offers(store.config.detail_limits.max_kwic);
    IndexPage {
        sample_analyzer_choices: store.sample_analyzers.choices(),
        sample_vibrato_available: store.context.dict_path().is_some(),
        search_scope: landing.search_scope,
        workbench_id: WorkbenchId::random().as_str().to_owned(),
        current_page: "corpus",
        seed_pattern: landing.seed_pattern,
        auto_run: landing.auto_run,
        run_when_ready: landing.run_when_ready,
        link_banner: landing.link_banner,
        link_notice: landing.link_notice,
        // Select against `corpus_context.corpus_key` so the selector matches the panel.
        corpora: CorpusOption::list(&store.corpora, &corpus_context.corpus_key),
        corpus_context,
        catalog_keys: store.catalogs.keys().map(str::to_owned).collect(),
        retained_default: landing.retained.map_or(0, |n| crate::state::link_retention(&retained_options, Some(n))),
        retained_options,
        run_controls: landing.run_controls,
    }
    .render().map_or_else(|_| {
        Html(
            "<div class=\"alert alert-error\" role=\"status\">Unable to render page. Please retry.</div>"
                .to_string(),
        )
    }, Html)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question_seed(html: &str) -> serde_json::Value {
        serde_json::from_str(
            html.split("id=\"question-seed\" type=\"application/json\">")
                .nth(1)
                .unwrap()
                .split("</script>")
                .next()
                .unwrap(),
        )
        .unwrap()
    }

    async fn ready_question_store() -> (tempfile::TempDir, RequestStore, String) {
        let (directory, _) = crate::corpus_runtime::test_ready_corpus(vec![vec![
            lingrep_core::token_match::TokenInfo::default().with_orth("猫"),
        ]]);
        let store = RequestStore::default();
        let runtime = std::sync::Arc::new(
            crate::corpus_runtime::CorpusRuntime::open(
                directory.path().join("unit.lingcorpus"),
                std::sync::Arc::clone(&store.context),
            )
            .await
            .unwrap(),
        );
        let digest =
            crate::corpus_context::identity_digest(&runtime.ready().await.unwrap().identity);
        let store = RequestStore::with_runtime(store.config.clone(), runtime);
        (directory, store, digest)
    }

    #[tokio::test]
    async fn question_root_seeds_standard_cli_links_with_full_identity_and_clause() {
        let (_directory, store, digest) = ready_question_store().await;
        let source = "p := [text=\"</script>\"].";
        let target = permalink::encode(source, "default", Some(&digest), Some(1000)).unwrap();
        let scope =
            serde_urlencoded::to_string([("s", r#"{"clause":"@document.year >= 1940"}"#)]).unwrap();
        let html = question_page(
            State(store.clone()),
            RawQuery(Some(format!(
                "{}&d=0&{scope}",
                target.strip_prefix("/?").unwrap()
            ))),
        )
        .await
        .unwrap()
        .0;
        let seed = question_seed(&html);
        assert_eq!(seed["source"], source);
        assert_eq!(seed["corpus"], "default");
        assert_eq!(
            seed["analysis"],
            store
                .corpora
                .resolve(None)
                .unwrap()
                .runtime
                .ready()
                .await
                .unwrap()
                .identity
                .as_str()
        );
        assert_eq!(seed["run"], "1");
        assert_eq!(seed["lines"], "1000");
        assert_eq!(seed["raw"], "@document.year >= 1940");
        assert!(!html.contains("</script>\"]."));
        let bare = question_page(
            State(store.with_default_pattern("default := [].")),
            RawQuery(None),
        )
        .await
        .unwrap()
        .0;
        let seed = question_seed(&bare);
        assert_eq!(seed["source"], "default := [].");
        assert_eq!(seed["run"], "0");
    }

    #[tokio::test]
    async fn a_link_pinned_to_an_unavailable_table_keeps_the_source_without_running() {
        let (_directory, store, _) = ready_question_store().await;
        let source = "p := [lemma near walk >= 0.8].";
        let pin = blake3::hash(b"original table").to_hex();
        let target = permalink::encode(source, "default", None, None).unwrap();
        let raw = format!("{}&w={pin}", target.strip_prefix("/?").unwrap());
        let html = question_page(State(store.clone()), RawQuery(Some(raw.clone())))
            .await
            .unwrap()
            .0;
        let seed = question_seed(&html);
        assert_eq!(seed["source"], source);
        assert_eq!(seed["run"], "0");
        assert_eq!(seed["vectors_blake3"], pin.as_str());
        let workbench = index_page(State(store), RawQuery(Some(raw))).await.0;
        assert!(workbench.contains("notice.vector_table_changed"));
        assert!(workbench.contains("p := [lemma near walk"));
    }

    #[tokio::test]
    async fn the_landing_selects_the_first_definition_that_is_not_count_only() {
        let (_directory, store, _digest) = ready_question_store().await;
        let seed_of = |source: &'static str| {
            let store = store.clone().with_default_pattern(source);
            async move { question_seed(&question_page(State(store), RawQuery(None)).await.unwrap().0) }
        };
        let seed = seed_of(
            "key: [upos]\nevery := [].\nkey: [lemma]\nnouns := (?<n> [upos=NOUN]).\n\
             key: [$n.lemma]\nreal := (?<n> [upos=NOUN]) [upos=ADP].\nlater := [upos=VERB].\n",
        )
        .await;
        assert_eq!(seed["pattern"], "real");
        assert_eq!(seed["run"], "0");
        for source in [
            "every := [].\nreal := [upos=NOUN] [upos=ADP].\n",
            "key: [upos]\nevery := [].\n",
            "every := [",
        ] {
            assert!(seed_of(source).await.get("pattern").is_none(), "{source}");
        }
    }

    #[tokio::test]
    async fn unsupported_legacy_options_scopes_and_identity_assertions_keep_workbench() {
        let (_directory, store, digest) = ready_question_store().await;
        let target = permalink::encode("legacy := [].", "default", Some(&digest), None).unwrap();
        let scope = serde_urlencoded::to_string([(
            "s",
            r#"{"included_sections":["abstract"],"include_unlabelled":false}"#,
        )])
        .unwrap();
        for suffix in ["&g=source", "&n=0", "&o=keep", &format!("&{scope}")] {
            let html = question_page(
                State(store.clone()),
                RawQuery(Some(format!(
                    "{}{suffix}",
                    target.strip_prefix("/?").unwrap()
                ))),
            )
            .await
            .unwrap()
            .0;
            assert!(html.contains("data-query-tab"), "{suffix}");
            assert!(!html.contains("id=\"question-seed\""));
        }
        let mismatch =
            permalink::encode("legacy := [].", "default", Some("deadbeefdead"), None).unwrap();
        let html = question_page(
            State(store),
            RawQuery(Some(mismatch.strip_prefix("/?").unwrap().into())),
        )
        .await
        .unwrap()
        .0;
        assert!(html.contains("permalink-banner"));
        let cold =
            permalink::encode("legacy := [].", "default", Some("deadbeefdead"), None).unwrap();
        let html = question_page(
            State(RequestStore::default()),
            RawQuery(Some(cold.strip_prefix("/?").unwrap().into())),
        )
        .await
        .unwrap()
        .0;
        assert!(!html.contains("id=\"question-seed\""));
        assert!(html.contains("legacy := []."));
    }

    #[tokio::test]
    async fn unreadable_question_links_seed_defaults_with_a_notice() {
        let html = question_page(
            State(RequestStore::default().with_default_pattern("default := [].")),
            RawQuery(Some("v=1&q=invalid".into())),
        )
        .await
        .unwrap()
        .0;
        let seed = question_seed(&html);
        assert_eq!(seed["source"], "default := [].");
        assert_eq!(seed["run"], "0");
        assert!(
            seed["notice"]
                .as_str()
                .unwrap()
                .contains("could not be read")
        );
    }

    #[test]
    fn complete_target_boundary_is_enforced() {
        let framing = "v=1&q=&k=default&c=abcdef012345";
        let query_len = MAX_REQUEST_TARGET_LEN - 2 - framing.len();
        let raw_at_limit = format!("v=1&q={}&k=default&c=abcdef012345", "A".repeat(query_len));
        assert_eq!(raw_at_limit.len() + 2, MAX_REQUEST_TARGET_LEN);
        assert!(parse_wire(&raw_at_limit).is_some());
        let raw_over_limit = format!("{raw_at_limit}A");
        assert!(parse_wire(&raw_over_limit).is_none());
    }

    #[test]
    fn strict_parser_accepts_only_the_emitted_shape() {
        let target =
            permalink::encode("p := [upos=VERB].", "default", Some("abcdef012345"), None).unwrap();
        let raw = target.strip_prefix("/?").unwrap();
        let params = parse_wire(raw).unwrap();
        assert_eq!(params.version, WIRE_VERSION);
        assert_eq!(params.corpus, Some("abcdef012345"));
        assert!(parse_wire(&format!("{raw}&q={}", params.query)).is_none());
        assert!(parse_wire(&format!("{raw}&extra=x")).is_none());
    }

    #[test]
    fn the_retention_is_a_positive_decimal_or_the_target_is_unreadable() {
        let target = permalink::encode("p := [].", "sci", None, Some(50)).unwrap();
        let raw = target.strip_prefix("/?").unwrap();
        assert_eq!(parse_wire(raw).unwrap().retained, Some(50));
        assert_eq!(parse_wire("v=1&q=AAAA&k=sci").unwrap().retained, None);
        for bad in ["r=0", "r=-1", "r=5x", "r=12345678", "r=50&r=50"] {
            assert!(
                parse_wire(&format!("v=1&q=AAAA&k=sci&{bad}")).is_none(),
                "{bad}"
            );
        }
    }

    #[test]
    fn run_option_keys_are_accepted_only_with_their_emitted_values() {
        use crate::templates::RunControls;
        assert_eq!(
            parse_wire("v=1&q=AAAA&k=sci").unwrap().run_controls,
            RunControls {
                policy_drops: false,
                derive_compounds: true,
                compound_length: CompoundLength::All,
                compound_category: CompoundCategory::Compound,
                document_reach: true,
                overlaps: Overlaps::Catalog,
            }
        );
        assert_eq!(
            parse_wire("v=1&q=AAAA&k=sci&d=0&g=source&n=0&o=keep&l=2")
                .unwrap()
                .run_controls,
            RunControls {
                policy_drops: false,
                derive_compounds: false,
                compound_length: CompoundLength::Pairs,
                compound_category: CompoundCategory::SourceCategories,
                document_reach: false,
                overlaps: Overlaps::Keep,
            }
        );
        for bad in [
            "d=1",
            "d=false",
            "l=1",
            "g=compound",
            "n=1",
            "d=0&d=0",
            "o=catalog",
            "o=all",
        ] {
            assert!(
                parse_wire(&format!("v=1&q=AAAA&k=sci&{bad}")).is_none(),
                "{bad}"
            );
        }
    }

    #[test]
    fn retired_targets_are_rejected() {
        assert!(parse_wire("v=1&q=AAAA&c=abcdef012345").is_none());
        assert!(parse_wire("v=2&q=AAAA&k=default&c=abcdef012345").is_none());
    }

    #[test]
    fn v1_accepts_a_selector_with_no_digest() {
        let target = permalink::encode("p := [].", "sci", None, None).unwrap();
        let params = parse_wire(target.strip_prefix("/?").unwrap()).unwrap();
        assert_eq!(params.corpus_key, "sci");
        assert_eq!(params.corpus, None);
    }

    #[test]
    fn a_selector_must_match_the_name_charset() {
        let bad = "v=1&q=AAAA&k=has%20space";
        assert!(parse_wire(bad).is_none());
    }

    /// Builds a two-corpus store (`default` and `sci`) with fictional
    /// filesystem paths for path-leak checks.
    async fn two_corpus_store(default_path: &str) -> crate::state::RequestStore {
        use std::path::PathBuf;

        use crate::corpus_context::corpus_display_name;
        use crate::state::{Config, DetailLimits, RequestStore};

        let science_path = "/private/corpora/science-b.jsonl";
        RequestStore::new(Config {
            dict_path: None,
            corpora: vec![
                (
                    CorpusName::default_key(),
                    PathBuf::from(default_path),
                    corpus_display_name(default_path),
                ),
                (
                    CorpusName::parse_declared("sci").unwrap(),
                    PathBuf::from(science_path),
                    corpus_display_name(science_path),
                ),
            ],
            input_format: None,
            markdown: lingrep_core::corpus::MarkdownReaderConfig::new(
                lingrep_core::corpus::SectionPolicy::default(),
            ),
            max_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
            detail_limits: DetailLimits { max_kwic: 1_000 },
        })
    }

    #[tokio::test]
    async fn the_selector_lists_every_corpus_and_never_leaks_a_path() {
        let store = two_corpus_store("/private/corpora/secret-a.jsonl").await;
        let html = super::index_page(axum::extract::State(store), axum::extract::RawQuery(None))
            .await
            .0;
        assert!(html.contains("data-corpus-select"));
        assert!(html.contains("value=\"sci\""));
        assert!(html.contains("value=\"default\" selected"));
        assert!(!html.contains("value=\"sci\" selected"));
        assert!(html.contains(">secret-a</option>"));
        assert!(html.contains(">science-b</option>"));
        // Omit the disabled placeholder when a slot resolves; two `selected`
        // options break failure-restore in app.js.
        assert!(!html.contains(r#"<option value="" disabled selected"#));
        assert!(!html.contains("/private/corpora"));
        assert!(!html.contains("secret-a.jsonl"));
    }

    #[tokio::test]
    async fn the_switch_status_region_sits_outside_the_polled_section() {
        let store = two_corpus_store("/private/corpora/secret-a.jsonl").await;
        let html = super::index_page(axum::extract::State(store), axum::extract::RawQuery(None))
            .await
            .0;
        let section_end = html
            .find("</section>")
            .expect("the corpus-context section is rendered");
        let status = html
            .find("data-corpus-select-status")
            .expect("corpus selector status element");
        assert!(
            status > section_end,
            "the live region must not sit inside the swapped section"
        );
    }

    #[tokio::test]
    async fn an_undeclared_corpus_keeps_the_decoded_pattern_and_offers_the_selector() {
        let store = two_corpus_store("/private/corpora/secret-a.jsonl").await;
        let target = permalink::encode("kept := [upos=VERB].", "gone", None, None).unwrap();
        let raw = target.strip_prefix("/?").unwrap().to_owned();
        let html = super::index_page(
            axum::extract::State(store),
            axum::extract::RawQuery(Some(raw)),
        )
        .await
        .0;

        assert!(html.contains("kept := [upos=VERB]."));
        assert!(html.contains("data-i18n=\"notice.unknown_corpus\""));
        assert!(!html.contains("data-i18n=\"notice.unreadable\""));
        assert!(!html.contains("data-autorun"));
        assert!(!html.contains("data-run-when-ready"));
        // Keep the disabled placeholder selected so choosing the first corpus
        // fires a change event.
        assert!(html.contains("data-corpus-select"));
        assert!(html.contains(r#"<option value="" disabled selected"#));
        assert!(!html.contains("value=\"default\" selected"));
        assert!(!html.contains("value=\"sci\" selected"));
    }

    #[tokio::test]
    async fn an_undeclared_corpus_with_an_undecodable_query_stays_unreadable() {
        let store = two_corpus_store("/private/corpora/secret-a.jsonl").await;
        let html = super::index_page(
            axum::extract::State(store),
            axum::extract::RawQuery(Some("v=1&q=notbase64url&k=gone".to_owned())),
        )
        .await
        .0;
        assert!(html.contains("data-i18n=\"notice.unreadable\""));
        assert!(!html.contains("data-i18n=\"notice.unknown_corpus\""));
    }

    #[tokio::test]
    async fn the_index_page_lists_every_discovered_catalog() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("alpha.lx"), "alpha := [].\n").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/beta.lx"), "beta := [].\n").unwrap();
        let index = std::sync::Arc::new(crate::catalog_index::CatalogIndex::discover(dir.path()));

        let store = crate::state::RequestStore::default().with_catalogs(index);
        let html = super::index_page(axum::extract::State(store), axum::extract::RawQuery(None))
            .await
            .0;

        assert!(html.contains("data-catalog-key=\"alpha.lx\""));
        assert!(html.contains("data-catalog-key=\"sub/beta.lx\""));
        assert!(html.contains("data-query-tab=\"catalogs\""));
    }
}
