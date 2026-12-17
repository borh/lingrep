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
/// A link whose `k` names a corpus this server does not declare. The pattern is
/// intact — only the corpus is missing — so this says what is wrong rather than
/// reporting the link as unreadable and discarding a query the server decoded
/// perfectly well. It names no remedy, because a single-corpus server renders no
/// selector to point at.
const NOTICE_UNKNOWN_CORPUS: LinkNotice = LinkNotice {
    text: "This link is for a corpus this server does not have, so the pattern was seeded but not run.",
    key: "notice.unknown_corpus",
};
/// A failed corpus is terminal, so "still loading" would contradict the context
/// panel's own "Corpus unavailable." The panel states the failure; this states
/// its consequence for the link.
const NOTICE_CORPUS_UNAVAILABLE: LinkNotice = LinkNotice {
    text: "The corpus is unavailable, so the pattern was seeded but not run.",
    key: "notice.corpus_unavailable",
};

pub fn routes() -> Router<RequestStore> {
    Router::new()
        .route("/", get(question_page))
        .route("/workbench", get(index_page))
}

/// A parsed landing target.
///
/// `corpus_key` **selects** and `corpus` **asserts**: `k` says which corpus the
/// link is for, while `c` says which content produced the results the sharer
/// saw. They are independent because a lazily built corpus has no identity yet —
/// an absent `c` means "no assertion", not "no corpus".
pub struct WireParams<'a> {
    pub search_scope: Option<crate::search_scope::SearchScope>,
    pub version: &'a str,
    pub query: &'a str,
    /// The mandatory corpus selector.
    pub corpus_key: &'a str,
    /// Optional content identity assertion.
    pub corpus: Option<&'a str>,
    pub vectors: Option<blake3::Hash>,
    /// The per-pattern retention the sender was reading, mapped onto this
    /// server's offers at landing.
    pub retained: Option<usize>,
    /// Absent `d`, `g` and `n` link keys retain the page's run-option defaults.
    pub run_controls: RunControls,
}

/// `r` is at most this many decimal digits, so it parses without overflow and
/// a huge value cannot pad the target.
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
    // The wire validator, not the operator one: `encode` always emits `k`, so
    // `k=default` is an ordinary target that this parser must accept.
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

/// Test-only re-export of the wire parser, so the endpoint test can prove that
/// what `encode` emits is what the landing page accepts. The two live in
/// different modules, and a mismatch between them is exactly the class of defect
/// this asserts against.
#[cfg(any(test, feature = "testing"))]
pub fn parse_wire_for_test(raw: &str) -> Option<WireParams<'_>> {
    parse_wire(raw)
}

/// The parsed request target.
enum Target<'a> {
    /// A bare `/`: no shared link at all.
    Bare,
    /// A target that did not parse. Distinguished from [`Target::Bare`] because
    /// only this one earns the "could not be read" notice.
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
    /// Queue the seeded query instead of abandoning it: the corpus is preparing,
    /// so the page runs it once the context poll reports readiness. Set only for
    /// a link that wanted to run — a bare landing has nothing to queue — and
    /// never together with `auto_run`.
    run_when_ready: bool,
    link_banner: Option<LinkBanner>,
    link_notice: Option<LinkNotice>,
    /// The link's retention, when it carried one.
    retained: Option<usize>,
    run_controls: RunControls,
}

/// What the selected corpus can currently say about itself.
///
/// Read from the very panel the page is about to render, rather than from a
/// second look at the runtime: two independent reads could disagree, and the
/// page would then contradict itself — a panel saying "Corpus unavailable."
/// above a notice saying "still loading" is exactly the defect this exists to
/// prevent.
enum Readiness<'a> {
    /// Has an identity, so a link's `c` can be compared against it.
    Ready(&'a str),
    /// Cold, checking or building: no identity yet, but not terminal.
    Preparing,
    /// Terminally failed.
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

/// Decide what the landing page seeds and whether it runs.
///
/// A link with no `c` asserts nothing, so a ready corpus simply runs it.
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
        // Ready, and the link asserts nothing about which content it saw.
        (Readiness::Ready(_), None) => run,
        // Ready, and the link's assertion names this content.
        (Readiness::Ready(live), Some(link)) if link == *live => run,
        (Readiness::Ready(live), Some(link)) => Landing {
            auto_run: false,
            link_banner: Some(LinkBanner {
                link_digest: link.to_string(),
                live_digest: (*live).to_string(),
            }),
            ..run
        },
        // No identity to compare, so nothing runs *yet*. The two not-ready
        // states are distinguished because the panel above renders them
        // differently, and a notice must not contradict it — and because only
        // preparing is transient: a link over a building corpus is queued, while
        // a failed corpus is terminal and has nothing to wait for.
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
    // The lookup must stay FALLIBLE: `k` arrives from the client's URL, so an
    // undeclared key is an ordinary miss and panicking here would be a trivial
    // denial of service.
    let Some(slot) = store.corpora.resolve(selected_key) else {
        return unknown_corpus_page(&store, &target);
    };
    // The step without which a never-selected slot stays Idle with readiness
    // Checking forever: start_or_observe only transitions from Idle, and nothing
    // else in a request path calls it. Idempotent once building or ready.
    slot.runtime.start_or_observe().await;
    let corpus_context = slot_context_view(slot).await;
    let landing = interpret(
        &target,
        &store.default_pattern,
        &Readiness::of(&corpus_context),
    );
    render_index(&store, landing, corpus_context)
}

/// The landing page for a target naming a corpus this server does not declare.
///
/// The query is kept: only the corpus is missing, so the decoded pattern is
/// seeded and the selector — rendered whenever this server declares more than
/// one corpus — is what retargets it. A target whose query does not decode is a
/// different defect and keeps the unreadable-link notice.
///
/// The panel carries the generic placeholder rather than any resolved slot, so a
/// guessed key reveals nothing about the server's configuration — least of all a
/// filesystem path.
fn unknown_corpus_page(store: &RequestStore, target: &Target<'_>) -> Html<String> {
    let (decoded, retained, run_controls) = match target {
        Target::Link(params) => (
            permalink::decode(params.query).ok(),
            params.retained,
            params.run_controls,
        ),
        // Unreachable for a validated configuration — a target naming no corpus
        // resolves to the default slot — but the default pattern is the honest
        // answer if it ever is reached.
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
        frequency_view: !store.frequency.is_empty(),
        seed_pattern: landing.seed_pattern,
        auto_run: landing.auto_run,
        run_when_ready: landing.run_when_ready,
        link_banner: landing.link_banner,
        link_notice: landing.link_notice,
        // Marked against the panel's own key rather than a second resolution,
        // so the selector always shows the corpus the panel describes.
        corpora: CorpusOption::list(&store.corpora, &corpus_context.corpus_key),
        corpus_context,
        catalog_keys: store.catalogs.keys().map(str::to_owned).collect(),
        retained_default: crate::state::link_retention(&retained_options, landing.retained),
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
                compound_category: CompoundCategory::Compound,
                document_reach: true,
                overlaps: Overlaps::Catalog,
            }
        );
        assert_eq!(
            parse_wire("v=1&q=AAAA&k=sci&d=0&g=source&n=0&o=keep")
                .unwrap()
                .run_controls,
            RunControls {
                policy_drops: false,
                derive_compounds: false,
                compound_category: CompoundCategory::SourceCategories,
                document_reach: false,
                overlaps: Overlaps::Keep,
            }
        );
        for bad in [
            "d=1",
            "d=false",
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
    fn retired_targets_are_refused() {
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

    /// A server declaring two corpora, the second keyed `sci`. Both paths are
    /// fictional: nothing here touches the filesystem, and the point of the
    /// fixture is that the path is *available to leak* and must not be.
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
        // A bare landing is pointed at the default corpus, so that option — and
        // only that one — is preselected.
        assert!(html.contains("value=\"default\" selected"));
        assert!(!html.contains("value=\"sci\" selected"));
        // The display name is what a researcher reads; the path it was derived
        // from must not reach the browser in any form.
        assert!(html.contains(">secret-a</option>"));
        assert!(html.contains(">science-b</option>"));
        // A resolved slot needs no placeholder: two `selected` options would
        // make the failure-restore in app.js pick the wrong one.
        assert!(!html.contains(r#"<option value="" disabled selected"#));
        assert!(!html.contains("/private/corpora"));
        assert!(!html.contains("secret-a.jsonl"));
    }

    /// The switch's live region must outlive the corpus-context poll, which
    /// replaces the whole `.corpus-context` section every few seconds while a
    /// corpus prepares. A region inside that section would be erased seconds
    /// after reporting; the pin is that the node is not in the swapped subtree.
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
            .expect("the switch reports somewhere");
        assert!(
            status > section_end,
            "the live region must not sit inside the swapped section"
        );
    }

    /// An undeclared `k` keeps the pattern the server already decoded. The
    /// selector is what makes keeping it
    /// actionable — the query is seeded, unrun, and retargetable.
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
        // Nothing runs: there is no corpus to run against until one is chosen.
        assert!(!html.contains("data-autorun"));
        assert!(!html.contains("data-run-when-ready"));
        // The selector is the retargeting affordance. No declared corpus claims
        // to be the one this page is pointed at, because none is — the
        // placeholder holds that position so that choosing the first corpus
        // still changes the control's value, and so still navigates.
        assert!(html.contains("data-corpus-select"));
        assert!(html.contains(r#"<option value="" disabled selected"#));
        assert!(!html.contains("value=\"default\" selected"));
        assert!(!html.contains("value=\"sci\" selected"));
    }

    /// A target that does not decode is a different defect from a target naming
    /// a corpus this server lacks, and keeps the unreadable-link notice.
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
