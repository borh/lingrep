use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use lingrep_web::{
    coordinator::RevisionRequest,
    revision::WorkbenchId,
    search_scope::SearchScope,
    state::{Config, DetailLimits, RequestStore},
};
use serde_json::{Value, json};
use tower::ServiceExt;

async fn explore(app: &Router, revision: u64, source: &str, focus: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/explore/draft/{revision}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"source":source,"focus":focus}).to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("response");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn counts_unbound_continuations_in_the_displayed_scope_without_replacing_results() {
    let (_fixture, runtime) = crate::v6_support::dependency_fixture(
        "1\tWe\twe\tPRON\t_\t_\t2\tnsubj\t_\t_\n\
         2\tsaw\tsee\tVERB\t_\t_\t0\troot\t_\t_\n\
         3\tdogs\tdog\tNOUN\tNNS\tNumber=Plur|Person[psor]=3\t2\tobj\t_\tLang=en|MSeg=dog-s|MGloss=dog-PL\n\
         4\tcats\tcat\tNOUN\t_\t_\t2\tobj\t_\tLang=en|Lang=fr\n",
    );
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
    let workbench = WorkbenchId::new("draft");
    let slot = store.corpora.resolve(None).expect("default corpus");
    let app = lingrep_web::app_router(store.clone());
    for search_scope in [
        SearchScope::WholeCorpus,
        SearchScope::filter(Some(vec![]), false, None),
    ] {
        let revision = store
            .coordinators
            .accept_revision(
                workbench.clone(),
                slot,
                RevisionRequest {
                    source: "seed := [upos=VERB].".into(),
                    search_scope,
                    ..Default::default()
                },
            )
            .await
            .expect("accepted");
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while store
                .coordinators
                .displayed_snapshot(&workbench, revision)
                .await
                .is_err()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("snapshot");
        let source = "explore := start:[upos=PRON] where h:[] -[nsubj]-> $start.";
        let (status, result) = explore(&app, revision.0, source, "h").await;
        assert_eq!(status, StatusCode::OK);
        if revision.0 == 2 {
            assert_eq!(result, json!({"matches":0,"starts":0,"relations":[]}));
            assert_eq!(explore(&app, 1, source, "h").await.0, StatusCode::CONFLICT);
            continue;
        }
        assert_eq!(
            result,
            json!({"matches":1,"starts":1,"relations":[{
                "relation":"obj","matches":2,"starts":1,"example":{
                    "tokens":[
                        {"text":"We","attributes":{"text":"We"},"lemma":"we","upos":"PRON","head":1,"rel":"nsubj"},
                        {"text":"saw","attributes":{"text":"saw"},"lemma":"see","upos":"VERB","head":-1,"rel":"root"},
                        {"text":"dogs","attributes":{"text":"dogs","xpos":"NNS","feat.Number":["Plur"],"feat.Person[psor]":["3"],"misc.lang":"en","morph.segment":["dog","s"],"morph.pair":["dog:dog","s:PL"],"morph.gloss":["dog","PL"]},"lemma":"dog","upos":"NOUN","head":1,"rel":"obj"},
                        {"text":"cats","attributes":{"text":"cats","miscset.lang":["en","fr"]},"lemma":"cat","upos":"NOUN","head":1,"rel":"obj"}
                    ],"bindings":{"start":0,"h":1},"next":2
                }
            }]})
        );
        let context = lingrep_web::corpus_context::slot_context_view(slot).await;
        let response = app
            .clone()
            .oneshot(
                Request::get("/api/inspect/draft/1/0/0/2")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let html = String::from_utf8(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        for key in ["misc.lang", "morph.segment", "feat.Person[psor]"] {
            assert!(context.token_keys.iter().any(|name| name == key), "{key}");
            assert!(html.contains(key), "{html}");
        }
        assert!(html.contains("MSeg=dog-s"));
        for (segment, expected) in [("s", 1), ("dog", 0)] {
            let source = format!(r"test := start:[morph.pair has {segment}\u003aPL].");
            let (status, result) = explore(&app, 1, &source, "start").await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(result["matches"], expected);
        }
        let response = app
            .clone()
            .oneshot(
                Request::get("/api/annotations")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(body["words"], 4);
        assert_eq!(body["fields"]["feat.Person[psor]"]["words"], 1);
        assert_eq!(body["fields"]["morph.pair"]["values"]["s:PL"], 1);
        assert_eq!(body["fields"]["misc.lang"]["values"]["en"], 1);
        assert_eq!(body["fields"]["miscset.lang"]["values"]["en"], 2);
        assert_eq!(body["fields"]["miscset.lang"]["values"]["fr"], 1);
        let (status, counts) = explore(
            &app,
            1,
            "explore := start:[misc.lang=en & feat.Person[psor] has 3 & morph.segment has dog].",
            "start",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(counts["matches"], 1);
        for (bad, focus) in [
            (source, "missing"),
            ("a := []. b := [].", "start"),
            ("invalid", "start"),
        ] {
            assert_eq!(
                explore(&app, 1, bad, focus).await.0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
        let (_, incoming) = explore(&app, 1, "explore := start:[upos=NOUN].", "start").await;
        assert_eq!(incoming["relations"][0]["relation"], "^obj");
        assert_eq!(incoming["relations"][0]["starts"], 2);
        let (_, extended) = explore(
            &app,
            1,
            "explore := start:[upos=PRON] where h:[] -[nsubj]-> $start, $h -[obj]-> n2:[].",
            "n2",
        )
        .await;
        assert_eq!(extended, json!({"matches":2,"starts":1,"relations":[]}));
    }
}
