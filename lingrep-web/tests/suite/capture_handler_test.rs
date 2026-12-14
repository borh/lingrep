// Exempt test/bench/example code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(
    clippy::string_slice,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::todo,
    clippy::unimplemented,
    clippy::unreachable,
    clippy::exit,
    clippy::unchecked_time_subtraction,
    clippy::unwrap_used
)]
use crate::v6_support::RevisionTestExt;
use askama::Template;
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use lingrep_core::corpus::conllu::EnhancedNodeId;
use lingrep_core::fsm::{GraphBinding, GraphNodeAttribute, Measurement};
use lingrep_core::token_match::{AttributeKey, TokenInfo};
use lingrep_web::graph_binding_view::GraphBindingView;
use lingrep_web::inspection::{CaptureInspection, CaptureOrdinal};
use lingrep_web::revision::WorkbenchId;
use lingrep_web::state::{Config, DetailLimits, RequestStore};
use lingrep_web::templates::{
    CaptureInspectionFragment, HitDetailFragment, KwicCaptureData, KwicCaptureLaneData,
    TrustedFragmentHtml,
};
use proptest::prelude::*;
use tower::ServiceExt;

use crate::render_security_support::{
    HTML_SECURITY_DELIMITERS, expected_html_text, safe_affix, security_payload,
};
use crate::v6_support::runtime_fixture;

async fn kwic_html(source: &str) -> String {
    detail_html(source, "/hit-detail/capture-handler/1/0/0").await
}

async fn detail_html(source: &str, path: &str) -> String {
    detail_html_with_tokens(
        source,
        path,
        vec![
            TokenInfo::default()
                .with_orth("食べる")
                .with_lemma("食べる"),
        ],
    )
    .await
}

async fn detail_html_with_tokens(source: &str, path: &str, tokens: Vec<TokenInfo>) -> String {
    let (_fixture, runtime) = runtime_fixture("capture-handler", vec![tokens]);
    detail_html_in(runtime, source, path).await
}

async fn detail_html_in(
    runtime: std::sync::Arc<lingrep_web::corpus_runtime::CorpusRuntime>,
    source: &str,
    path: &str,
) -> String {
    let store = RequestStore::with_runtime(
        Config {
            dict_path: None,
            corpora: Vec::new(),
            input_format: None,
            markdown: lingrep_core::corpus::MarkdownReaderConfig::new(
                lingrep_core::corpus::SectionPolicy::default(),
            ),
            max_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
            detail_limits: DetailLimits { max_kwic: 10 },
        },
        runtime,
    );
    let workbench = WorkbenchId::new("capture-handler");
    let slot = store
        .corpora
        .resolve(None)
        .expect("a validated configuration declares a default corpus");
    store
        .coordinators
        .accept_next_revision(workbench.clone(), slot, source.into())
        .await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if store
                .coordinators
                .snapshot(&workbench)
                .await
                .and_then(|view| view.state.displayed_snapshot().cloned())
                .is_some()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let response = Router::new()
        .merge(lingrep_web::handlers::pattern_detail::routes())
        .with_state(store)
        .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert!(response.status().is_success());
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

#[tokio::test]
async fn retained_hit_opens_its_document_and_paragraph_with_the_occurrence_highlighted() {
    for scope in ["paragraph", "document"] {
        let html = detail_html(
            "a := [text=食べる].",
            &format!("/hit-context/capture-handler/1/0/0/{scope}"),
        )
        .await;
        assert!(html.contains("<mark>食べる</mark>"), "{html}");
        assert!(html.contains("data-reading-page"), "{html}");
    }
}

#[tokio::test]
async fn hit_route_tracks_the_selected_graph_assignment_and_empty_node() {
    let (_fixture, runtime) = crate::v6_support::dependency_fixture(
        "1\tsee\tsee\tVERB\t_\t_\t0\troot\t0:root\t_\n\
         1.1\tpro\tpro\tVERB\t_\t_\t_\t_\t1:conj\t_\n\
         2\tme\tI\tPRON\t_\t_\t1\tobj\t1.1:obj\t_\n\
         3\tyou\tyou\tPRON\t_\t_\t1\tobj\t1.1:obj\t_\n",
    );
    for ordinal in 0..2 {
        let html = detail_html_in(
            runtime.clone(),
            "p := v:[text=see] where $v -[enhanced path(conj ^conj conj obj)]-> d:[], $v -[+ obj]-> $d.",
            &format!("/hit-detail/capture-handler/1/0/{ordinal}"),
        ).await;
        let ids = html
            .split("data-route-node=\"")
            .skip(1)
            .map(|chunk| chunk.split('"').next().unwrap())
            .collect::<Vec<_>>();
        let end = if ordinal == 0 { "2" } else { "3" };
        assert_eq!(ids, ["1", "1.1", "1", "1.1", end, "1", end], "{html}");
    }
    assert!(!kwic_html("p := [].").await.contains("data-route-node"));
}

#[tokio::test]
async fn hit_route_never_displays_a_partial_path() {
    use std::fmt::Write as _;
    for length in [512, 513] {
        let mut sentence = String::from("1\tsee\tsee\tVERB\t_\t_\t0\troot\t_\t_\n");
        for id in 2..=length {
            let word = if id == length { "end" } else { "mid" };
            writeln!(
                sentence,
                "{id}\t{word}\t_\tNOUN\t_\t_\t{}\tobj\t_\t_",
                id - 1
            )
            .unwrap();
        }
        let (_fixture, runtime) = crate::v6_support::dependency_fixture(&sentence);
        let html = detail_html_in(
            runtime,
            "p := v:[text=see] where $v -[+ obj]-> d:[text=end].",
            "/hit-detail/capture-handler/1/0/0",
        )
        .await;
        assert_eq!(
            html.matches("data-route-node=").count(),
            if length == 512 { 512 } else { 0 }
        );
        assert_eq!(html.contains("hit.route_unavailable"), length > 512);
    }
}

#[tokio::test]
async fn hit_inspector_shows_overlapping_candidates_suppressed_by_policy() {
    let html = kwic_html("a := [text=食べる]. b := [text=食べる]. policy resolve patterns rank: [longest, start, end, pattern]. end").await;
    assert!(html.contains("data-overlap-warning"), "{html}");
    assert!(html.contains("<code>b</code>"), "{html}");
    assert!(html.contains("Suppressed"), "{html}");
    assert!(html.contains("0..1"), "{html}");
    assert!(
        !kwic_html("a := [text=食べる].")
            .await
            .contains("data-overlap-warning")
    );
}

#[tokio::test]
async fn pattern_detail_flags_sample_overlaps_before_policy() {
    let html = detail_html("a := [text=食べる]. b := [text=食べる]. policy resolve patterns rank: [longest, start, end, pattern]. end", "/pattern-detail/capture-handler/1/0").await;
    assert!(html.contains("data-overlap-warning"), "{html}");
    assert!(html.contains("1 of 1 shown matches"), "{html}");
    assert!(html.contains("<code>b</code>"), "{html}");
    assert!(html.contains("class=\"overlap-marker\""), "{html}");
}

#[tokio::test]
async fn hit_inspector_explains_a_hit_with_its_scan_lookaround_windows() {
    let source =
        "b := [text=食べる]. a := [text=食べる] followed_by([text=来る], within=document).";
    let html = |next: &'static str| async move {
        let (_fixture, runtime) = runtime_fixture(
            "capture-handler",
            vec![
                vec![TokenInfo::default().with_orth("食べる")],
                vec![TokenInfo::default().with_orth(next)],
            ],
        );
        detail_html_in(runtime, source, "/hit-detail/capture-handler/1/0/0").await
    };
    let read = html("来る").await;
    assert!(read.contains("data-overlap-warning"), "{read}");
    assert!(read.contains("<code>a</code>"), "{read}");
    assert!(!html("見る").await.contains("data-overlap-warning"));
}

#[tokio::test]
async fn hit_inspector_explains_span_constrained_candidates_with_the_stored_span_layer() {
    for constrained in [
        "within_span: \"bunsetsu\"\nb := [text=食べる].",
        "b := (?<v> [text=食べる]) where span(bunsetsu, $v.whole@VP).",
        "span_dependency: {kind: \"bunsetsu\", dependent: \"d\", governor: \"g\"}\n\
         b := (?<d> [text=飯]) [text=を] (?<g> [text=食べる]).",
    ] {
        let chunk = |start, end, label: &str, governor| lingrep_core::token_match::SentenceSpan {
            annotations: None,
            kind: "bunsetsu".into(),
            start,
            end,
            head: Some(start),
            label: Some(label.into()),
            governor,
        };
        let (_fixture, runtime) = crate::v6_support::runtime_fixture_with_spans(
            "capture-handler",
            vec![vec![
                TokenInfo::default().with_orth("飯"),
                TokenInfo::default().with_orth("を"),
                TokenInfo::default().with_orth("食べる"),
            ]],
            vec![vec![chunk(0, 2, "NP", Some(1)), chunk(2, 3, "VP", None)]],
        );
        let source = format!("a := [text=食べる]. {constrained}");
        let scanned = detail_html_in(
            runtime.clone(),
            &source,
            "/pattern-detail/capture-handler/1/1",
        )
        .await;
        assert!(
            scanned.contains("1 of 1 shown matches"),
            "{constrained}: {scanned}"
        );
        let html = detail_html_in(runtime, &source, "/hit-detail/capture-handler/1/0/0").await;
        assert!(
            html.contains("data-overlap-warning"),
            "{constrained}: {html}"
        );
        assert!(html.contains("<code>b</code>"), "{constrained}: {html}");
    }
}

#[tokio::test]
async fn repeated_sentence_hits_keep_their_own_overlap_spans() {
    let source = "a := [text=食べる]. b := [text=食べる].";
    let tokens = vec![TokenInfo::default().with_orth("食べる"); 2];
    let html = detail_html_with_tokens(
        source,
        "/pattern-detail/capture-handler/1/0",
        tokens.clone(),
    )
    .await;
    assert!(html.contains("2 of 2 shown matches"), "{html}");
    assert_eq!(
        html.matches("class=\"overlap-marker\"").count(),
        2,
        "{html}"
    );
    for (ordinal, span) in [(0, "0..1"), (1, "1..2")] {
        let html = detail_html_with_tokens(
            source,
            &format!("/hit-detail/capture-handler/1/0/{ordinal}"),
            tokens.clone(),
        )
        .await;
        assert!(html.contains("<code>b</code>"), "{html}");
        assert!(html.contains(span), "{html}");
        assert!(!html.contains("Suppressed"), "{html}");
    }
}

#[tokio::test]
async fn kwic_renders_capture_name_path_range_and_text_equivalent() {
    let html = kwic_html("outer := (?<unit> [text=食べる]).").await;
    // Hit details render inside the dock, with no disclosure wrapper or
    // per-hit close control — the dock owns close semantics.
    assert!(html.contains("class=\"hit-detail\""));
    assert!(!html.contains("class=\"hit-inspector-disclosure\""));
    assert!(!html.contains("data-clear-hit"));
    assert!(!html.contains("kwic-inspector-row"));
    assert!(!html.contains(">Close</button>"));
    assert!(html.contains("class=\"hit-capture-list\""));
    assert!(html.contains("capture-selector hit-capture-item"));
    assert!(html.contains("data-capture-target="));
    assert!(html.contains("aria-controls="));
    assert!(html.contains("unit"));
    assert!(html.contains("outer/unit"));
    assert!(html.contains("tokens 0..1"));
    assert!(html.contains("食べる"));
    assert!(html.contains("<button"));
    assert!(!html.contains("class=\"hit-detail-scroll\""));
    assert!(!html.contains("class=\"hit-capture-lane\""));
}

#[derive(Clone, Copy, Debug)]
enum CaptureSite {
    Name,
    Path,
    Text,
}

const CAPTURE_SITES: [CaptureSite; 3] = [CaptureSite::Name, CaptureSite::Path, CaptureSite::Text];

fn capture_with(site: CaptureSite, payload: &str) -> CaptureInspection {
    let mut capture = CaptureInspection {
        ordinal: CaptureOrdinal::new(0),
        name: "capture-name".into(),
        path: "pattern/capture-name".into(),
        span: 0..1,
        text: "captured-text".into(),
    };
    match site {
        CaptureSite::Name => capture.name = payload.into(),
        CaptureSite::Path => capture.path = payload.into(),
        CaptureSite::Text => capture.text = payload.into(),
    }
    capture
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn every_capture_field_escapes_every_html_delimiter(
        prefix in safe_affix(),
        suffix in safe_affix(),
    ) {
        for site in CAPTURE_SITES {
            for delimiter in HTML_SECURITY_DELIMITERS {
                let payload = security_payload(&prefix, delimiter, &suffix);
                let expected = expected_html_text(&payload);
                let capture = capture_with(site, &payload);
                let html = CaptureInspectionFragment { capture: &capture }
                    .render()
                    .unwrap();

                prop_assert!(
                    !html.contains(&payload),
                    "raw payload survived at {site:?} for {delimiter:?}",
                );
                prop_assert_eq!(
                    html.matches(&expected).count(),
                    1,
                    "escaped payload count at {:?} for {:?}",
                    site,
                    delimiter,
                );
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum OuterCaptureSite {
    Name,
    Text,
}

const OUTER_CAPTURE_SITES: [OuterCaptureSite; 2] = [OuterCaptureSite::Name, OuterCaptureSite::Text];

fn outer_capture_fragment(site: OuterCaptureSite, payload: &str) -> String {
    let mut capture = KwicCaptureData {
        ordinal: 0,
        name: "capture-name".into(),
        text: "captured-text".into(),
        start: 0,
        end: 1,
        grid_start: 1,
        grid_span: 1,
        detail_html: TrustedFragmentHtml::from_rendered(String::new()),
    };
    match site {
        OuterCaptureSite::Name => capture.name = payload.into(),
        OuterCaptureSite::Text => capture.text = payload.into(),
    }
    HitDetailFragment {
        routes: Some(vec![]),
        dependency: None,
        lang: "ja",
        interpretations: &[],
        overlaps: Vec::new(),
        reference_ordinal: 0,
        workbench_id: "wb",
        revision: 1,
        pattern_key: 0,
        id_prefix: "hit-capture-0-0".into(),
        tokens: Vec::new(),
        capture_lanes: vec![KwicCaptureLaneData {
            captures: vec![capture],
        }],
        captures: Vec::new(),
        graph_bindings: Vec::new(),
        provenance: None,
        read: "0.0.1".into(),
        debug_href: "sample?sentence=0".into(),
    }
    .render()
    .unwrap()
}

#[test]
fn hit_detail_renders_typed_graph_bindings() {
    let bindings = [
        GraphBinding::Measure {
            name: "mean_distance".into(),
            value: Measurement::Number {
                sum: 3,
                count: std::num::NonZeroU64::new(2).unwrap(),
            },
        },
        GraphBinding::Count {
            name: "objects".into(),
            value: Some(0),
        },
        GraphBinding::Count {
            name: "unknown_count".into(),
            value: None,
        },
        GraphBinding::Measure {
            name: "mean_empty".into(),
            value: Measurement::Empty,
        },
        GraphBinding::Measure {
            name: "no_layer".into(),
            value: Measurement::Unavailable,
        },
        GraphBinding::Measure {
            name: "cycle".into(),
            value: Measurement::InvalidTree,
        },
        GraphBinding::Node {
            name: "predicate".into(),
            node: EnhancedNodeId::Empty {
                boundary: 14,
                subindex: 1,
            },
            attributes: Box::new([GraphNodeAttribute {
                name: AttributeKey::new("lemma").unwrap(),
                value: "have".into(),
            }]),
        },
        GraphBinding::Edge {
            name: "role".into(),
            head: EnhancedNodeId::Empty {
                boundary: 14,
                subindex: 1,
            },
            dependent: EnhancedNodeId::Word { token_index: 7 },
            relation: "obl".into(),
        },
    ];
    let html = HitDetailFragment {
        routes: Some(vec![]),
        dependency: None,
        lang: "ja",
        interpretations: &[],
        overlaps: Vec::new(),
        reference_ordinal: 0,
        workbench_id: "wb",
        revision: 1,
        pattern_key: 0,
        id_prefix: "hit-capture-0-0".into(),
        tokens: Vec::new(),
        capture_lanes: Vec::new(),
        captures: Vec::new(),
        graph_bindings: bindings.iter().map(GraphBindingView).collect(),
        provenance: None,
        read: "0.0.1".into(),
        debug_href: "sample?sentence=0".into(),
    }
    .render()
    .unwrap();

    assert!(html.contains("class=\"hit-graph-bindings\""));
    assert!(html.contains(r#"data-i18n="hit.graph_measure">Measurement</span> <code>1.5</code>"#));
    assert!(html.contains(r#"data-i18n="hit.graph_count">Count</span> <code>0</code>"#));
    for label in ["unknown", "empty", "unavailable", "invalid_tree"] {
        assert!(html.contains(&format!(r#"data-i18n="hit.value_{label}""#)));
    }
    assert!(html.contains("predicate"));
    assert!(html.contains("14.1"));
    assert!(html.contains("lemma"));
    assert!(html.contains("have"));
    assert!(html.contains("role"));
    assert!(html.contains("obl"));
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn outer_capture_name_and_text_escape_every_html_delimiter(
        prefix in safe_affix(),
        suffix in safe_affix(),
    ) {
        for site in OUTER_CAPTURE_SITES {
            for delimiter in HTML_SECURITY_DELIMITERS {
                let payload = security_payload(&prefix, delimiter, &suffix);
                let expected = expected_html_text(&payload);
                let html = outer_capture_fragment(site, &payload);

                prop_assert!(
                    !html.contains(&payload),
                    "raw outer capture payload survived at {site:?} for {delimiter:?}",
                );
                prop_assert_eq!(
                    html.matches(&expected).count(),
                    1,
                    "outer escaped payload count at {:?} for {:?}",
                    site,
                    delimiter,
                );
                let expected_site = match site {
                    OuterCaptureSite::Name => {
                        format!("<span>{expected}</span><span lang=\"ja\">")
                    }
                    OuterCaptureSite::Text => {
                        format!(
                            "<span lang=\"ja\">{expected}</span><span data-i18n=\"hit.tokens_range\""
                        )
                    }
                };
                prop_assert!(
                    html.contains(&expected_site),
                    "outer escaped payload missing from {site:?}",
                );
            }
        }
    }
}

#[tokio::test]
async fn capture_free_kwic_omits_capture_controls_and_empty_lanes() {
    let html = kwic_html("plain := [text=食べる].").await;
    assert!(!html.contains("class=\"hit-capture-list\""));
    assert!(!html.contains("class=\"capture-inspection\""));
}

#[tokio::test]
async fn capture_nesting_increases_rendered_kwic_payload() {
    let capture_free = kwic_html("plain := [text=食べる].").await;
    let one_capture = kwic_html("outer := (?<unit> [text=食べる]).").await;
    let nested = kwic_html("outer := (?<whole> (?<unit> [text=食べる])).").await;
    assert!(capture_free.len() < one_capture.len());
    assert!(one_capture.len() < nested.len());
}
