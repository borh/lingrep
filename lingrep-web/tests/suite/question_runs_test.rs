#![allow(clippy::unwrap_used)]

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use lingrep_cli_common::protocol::diagnostic::{
    DiagnosticEnvelope, DiagnosticEvent, DiagnosticStage,
};
use lingrep_core::corpus::{MetadataScalar, MetadataValue};
use lingrep_core::token_match::TokenInfo;
use lingrep_web::coordinator::RevisionRequest;
use lingrep_web::corpus_runtime::{CorpusIdentity, CorpusRuntime};
use lingrep_web::corpus_set::CorpusName;
use lingrep_web::revision::{AttemptPhase, WorkbenchId};
use lingrep_web::server_context::ServerContext;
use lingrep_web::state::{Config, DetailLimits, RequestStore};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::v6_support::{ArtifactFixture, build_artifact_with_metadata, open_artifact};

const SOURCE: &str = r#"key: [$item.lemma]
transform: [{op: "substitute", component: "last", attr: "lemma"}, {op: "join"}]
tags: {origin: "fixture"}
pattern phrase := (?<item> [lemma=cat]) [text=is].
pattern copula := [text=is].
"#;

fn config(path: std::path::PathBuf) -> Config {
    Config {
        dict_path: Some("/unused/question-test.dic".into()),
        corpora: vec![(CorpusName::default_key(), path, "fixture".into())],
        input_format: None,
        markdown: lingrep_core::corpus::MarkdownReaderConfig::new(
            lingrep_core::corpus::SectionPolicy::default(),
        ),
        max_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
        detail_limits: DetailLimits { max_kwic: 2 },
    }
}

fn fixture(capacity: usize) -> (ArtifactFixture, RequestStore, String) {
    let sentence = vec![
        TokenInfo::default()
            .with_orth("cat")
            .with_lemma("cat")
            .with_pos("NOUN"),
        TokenInfo::default()
            .with_orth("is")
            .with_lemma("be")
            .with_pos("AUX"),
        TokenInfo::default().with_orth("。"),
    ];
    let metadata = |title: &str, author: &str| {
        vec![
            (
                "title".into(),
                MetadataValue::Scalar(MetadataScalar::String(title.into())),
            ),
            (
                "author".into(),
                MetadataValue::Scalar(MetadataScalar::String(author.into())),
            ),
        ]
        .into_boxed_slice()
    };
    let fixture = build_artifact_with_metadata(
        vec![
            ("a.md", 0, false, vec![sentence.clone(); 35]),
            ("b.md", 1, false, vec![sentence; 7]),
        ],
        vec![],
        vec![metadata("A Study", "A"), metadata("B Study", "B")],
    );
    let artifact = open_artifact(&fixture);
    let identity = lingrep_corpus::format_identity(artifact.analysis_identity().as_bytes());
    let context = Arc::new(ServerContext::new("/unused/question-test.dic").unwrap());
    let runtime = Arc::new(CorpusRuntime::from_ready(
        CorpusIdentity::new(&identity),
        artifact,
        context,
    ));
    let store = RequestStore::with_runtime_capacity(
        config(fixture.path.clone()),
        runtime,
        NonZeroUsize::new(capacity).unwrap(),
    );
    (fixture, store, identity)
}

async fn request(
    app: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> axum::response::Response {
    let mut request = Request::builder().method(method).uri(path);
    let body = if let Some(body) = body {
        request = request.header("Content-Type", "application/json");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    app.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

async fn json_response(response: axum::response::Response, expected: StatusCode) -> Value {
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

async fn submit(app: &Router, source: &str, condition: &str, identity: Option<&str>) -> String {
    let response = request(app, Method::POST, "/api/questions/runs", Some(json!({"source":source,"dataset":"default","where":condition,"expected_analysis_identity":identity}))).await;
    json_response(response, StatusCode::OK).await["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn updates(app: &Router, id: &str) -> Vec<Value> {
    let response = request(
        app,
        Method::GET,
        &format!("/api/questions/runs/{id}/events"),
        None,
    )
    .await;
    collect_updates(response).await
}

#[tokio::test]
async fn published_run_retains_its_overlap_and_selection_for_cli_replay() {
    let (_fixture, store, _) = fixture(4);
    let app = lingrep_web::app_router(store);
    let source = "wide := [text=cat] [text=is].\nnarrow := [text=is].";
    let resolved =
        format!("{source}\npolicy\n  resolve patterns rank: [longest, start, end, pattern].\nend");
    for (source, overlaps, pattern, document, counts) in [
        (
            resolved.as_str(),
            None,
            None,
            None,
            json!({"wide":42,"narrow":0}),
        ),
        (
            resolved.as_str(),
            Some("keep"),
            None,
            None,
            json!({"wide":42,"narrow":42}),
        ),
        (
            source,
            Some("longest"),
            None,
            None,
            json!({"wide":42,"narrow":0}),
        ),
        (
            source,
            Some("longest"),
            Some("narrow"),
            None,
            json!({"narrow":0}),
        ),
        (
            source,
            Some("longest"),
            Some("wide"),
            Some(0),
            json!({"wide":35}),
        ),
        (
            resolved.as_str(),
            Some("keep"),
            Some("narrow"),
            None,
            json!({"narrow":42}),
        ),
    ] {
        let recipe = json!({"source":source,"dataset":"default","overlaps":overlaps,"pattern":pattern,"document":document});
        let result = json_response(
            request(&app, Method::POST, "/api/questions/runs", Some(recipe)).await,
            StatusCode::OK,
        )
        .await;
        let id = result["id"].as_str().unwrap();
        let _ = updates(&app, id).await;
        let result = run_snapshot(&app, id).await;
        assert_eq!(result["phase"], "complete", "{result}");
        assert_eq!(result["counts"], counts);
        assert_eq!(result["contract_run"]["overlaps"], json!(overlaps));
        let selection = result["contract_run"]["selection"].as_object().unwrap();
        assert_eq!(selection.get("pattern").and_then(Value::as_str), pattern);
        assert_eq!(selection.get("document").and_then(Value::as_u64), document);
    }
    let invalid = request(
        &app,
        Method::POST,
        "/api/questions/runs",
        Some(json!({"source":source,"dataset":"default","overlaps":"unknown"})),
    )
    .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
}

async fn collect_updates(response: axum::response::Response) -> Vec<Value> {
    tokio::time::timeout(Duration::from_secs(5), UpdateReader::new(response).rest())
        .await
        .expect("question SSE must terminate")
}

fn expected_match(sequence: u64) -> Value {
    let sentence = sequence / 2;
    let phrase = sequence.is_multiple_of(2);
    let (document, local, source, title, author) = if sentence < 35 {
        (0, sentence, "a.md", "A Study", "A")
    } else {
        (1, sentence - 35, "b.md", "B Study", "B")
    };
    let cat = json!({"index":0,"attributes":{"text":"cat","lemma":"cat"}});
    // The fixture's tokens carry no source spans, so the space between the
    // two Latin words is the one guessed from their script.
    let copula = json!({"index":1,"space_before":true,"attributes":{"text":"is","lemma":"be"}});
    let punctuation = json!({"index":2,"attributes":{"text":"。"}});
    let mut row = json!({
        "sequence":sequence,"pattern":if phrase{"phrase"}else{"copula"},
        "definition":if phrase{"phrase"}else{"copula"},
        "span":{"start":u64::from(!phrase),"end":2},
        "captures":if phrase{vec![json!({"name":"item","hygienic_path":"phrase/item","span":{"start":0,"end":1}})]}else{vec![]},
        "corpus_sentence_ordinal":sentence,"document_ordinal":document,"document_sentence_ordinal":local,
        "source_name":source,"source_metadata":{"document":{"title":title,"author":author}},
        "surface":if phrase{"cat is"}else{"is"},
        "tokens":if phrase{vec![cat.clone(),copula]}else{vec![copula]},
        "left_context":if phrase{vec![]}else{vec![cat]},"right_context":[punctuation]
    });
    if phrase {
        row["unit"] = json!("catbe");
        row["key"] = json!([{"kind":"scalar","name":"$item.lemma","value":"cat"}]);
        row["tags"] = json!([{"name":"origin","value":"fixture"}]);
    }
    row
}

#[tokio::test]
async fn completed_run_pages_work_samples_reader_and_results() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store);
    let id = submit(&app, SOURCE, "", Some(&identity)).await;
    assert_eq!(
        updates(&app, &id).await.last().unwrap()["patch"]["phase"],
        "complete"
    );
    work_samples_reach_later_documents_and_page_each_work_independently(&app, &id).await;
    reader_requests_only_the_selected_match_and_adjacent_document_ordinals(&app, &id).await;
    work_results_page_complete_hits_across_work_boundaries(&app, &id).await;
}

async fn work_samples_reach_later_documents_and_page_each_work_independently(
    app: &Router,
    id: &str,
) {
    let endpoint = format!("/api/questions/runs/{id}/work-samples?pattern=phrase");
    let get = async |suffix: &str| {
        let address = format!("{endpoint}{suffix}");
        json_response(
            request(app, Method::GET, &address, None).await,
            StatusCode::OK,
        )
        .await
    };
    let page = get("").await;
    assert_eq!(page["total"], 2);
    assert_eq!(
        page["dispersion"],
        json!({"scanned":2,"bins":[0,0,1,1],"max":35})
    );
    assert!(page["next"].is_null());
    for (at, (document, matches, first_sequence)) in
        [(0, 35, 0), (1, 7, 70)].into_iter().enumerate()
    {
        let group = &page["groups"][at];
        assert_eq!(group["document"]["ordinal"], document);
        assert_eq!(group["document"]["matches"], matches);
        assert_eq!(group["rows"].as_array().unwrap().len(), 3);
        for (index, row) in group["rows"].as_array().unwrap().iter().enumerate() {
            let mut expected = expected_match(first_sequence + index as u64 * 2);
            expected["sentence_text"] = json!(["", "cat is", "。"]);
            expected["work_location"] = json!({"paragraph_start":1,"sentence":index+1});
            assert_eq!(*row, expected);
        }
        assert_eq!(group["next"], first_sequence + 4);
    }
    assert_eq!(get("&per_work=4").await, page);
    let overview = get("&per_work=1").await;
    let mut expected = page.clone();
    for group in expected["groups"].as_array_mut().unwrap() {
        group["rows"].as_array_mut().unwrap().truncate(1);
        group["next"] = group["rows"][0]["sequence"].clone();
    }
    assert_eq!(overview, expected);
    for offset in [1, 2] {
        let suffix = get(&format!("&offset={offset}")).await;
        assert_eq!(
            suffix,
            json!({
                "groups": &page["groups"].as_array().unwrap()[offset..],
                "dispersion": page["dispersion"],
                "start":offset, "previous":0,
                "total": 2,
                "next": null
            })
        );
    }
    let more = get("&document=1&after=74").await;
    assert_eq!(more["groups"].as_array().unwrap().len(), 1);
    assert_eq!(more["groups"][0]["rows"][0]["sequence"], 76);
    assert_eq!(more["groups"][0]["next"], 80);
    let last = get("&document=1&after=80").await;
    assert_eq!(last["groups"][0]["rows"][0]["sequence"], 82);
    assert_eq!(last["groups"][0].get("next"), Some(&Value::Null));
    assert_eq!(last["groups"][0]["edition"], "");
}

async fn reader_requests_only_the_selected_match_and_adjacent_document_ordinals(
    app: &Router,
    id: &str,
) {
    let endpoint = format!("/api/questions/runs/{id}/documents?pattern=phrase");
    let get = async |query: &str| {
        json_response(
            request(app, Method::GET, &format!("{endpoint}&{query}"), None).await,
            StatusCode::OK,
        )
        .await
    };
    assert_eq!(
        get("reader=match&document=0&limit=1").await,
        json!({"document":0,"previous_document":null,"next_document":1,"rows":[expected_match(0)]})
    );
    assert_eq!(
        get("reader=match&document=1&after=71").await,
        json!({"document":1,"previous_document":0,"next_document":null,"rows":[expected_match(72)]})
    );
    assert_eq!(
        get("reader=neighbors&document=1").await,
        json!({"document":1,"previous_document":0,"next_document":null,"rows":[]})
    );
    assert_eq!(
        get("reader=match&document=9").await,
        json!({"document":9,"previous_document":null,"next_document":null,"rows":[]})
    );
    for query in [
        "reader=match",
        "reader=neighbors&document=1&q=foo",
        "reader=match&document=1&continuous=1",
    ] {
        let response = request(app, Method::GET, &format!("{endpoint}&{query}"), None).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}

async fn work_results_page_complete_hits_across_work_boundaries(app: &Router, id: &str) {
    let endpoint = format!("/api/questions/runs/{id}/work-results?pattern=phrase");
    let get = async |query: &str| {
        json_response(
            request(app, Method::GET, &format!("{endpoint}&{query}"), None).await,
            StatusCode::OK,
        )
        .await
    };
    let ranked = get("order=density&limit=36").await;
    assert_eq!(ranked["groups"][0]["tokens"], 105);
    assert_eq!(ranked["groups"][1]["tokens"], 21);
    assert_eq!(ranked["groups"][1]["rows"][0]["sequence"], 70);
    assert_eq!(ranked["next"], 35);
    let rest = get("order=density&limit=36&after=35").await;
    assert_eq!(rest["groups"][0]["rows"][0]["sequence"], 72);
    assert_eq!(rest["previous"], -1);
    let first = get("limit=34").await;
    assert_eq!(first["total"], 2);
    assert_eq!(
        first["dispersion"],
        json!({"scanned":2,"bins":[0,0,1,1],"max":35})
    );
    assert_eq!(first["start"], 0);
    assert_eq!(first["next"], 66);
    assert!(first["previous"].is_null());
    assert_eq!(first["groups"].as_array().unwrap().len(), 1);
    assert_eq!(first["groups"][0]["rows"].as_array().unwrap().len(), 34);

    let second = get("limit=34&after=66").await;
    assert_eq!(second["total"], 2);
    assert_eq!(second["dispersion"], first["dispersion"]);
    assert_eq!(second["start"], 34);
    assert!(second["next"].is_null());
    assert_eq!(second["previous"], -1);
    assert_eq!(second["groups"].as_array().unwrap().len(), 2);
    for (at, (title, author, matches, sequences)) in
        [("A Study", "A", 35, 68..70), ("B Study", "B", 7, 70..84)]
            .into_iter()
            .enumerate()
    {
        let group = &second["groups"][at];
        assert!(group.get("next").is_none());
        assert_eq!(group["edition"], "");
        assert_eq!(
            group["document"],
            json!({"ordinal":at,"title":title,"author":author,"matches":matches})
        );
        let expected = sequences.step_by(2).map(|sequence| {
            let mut row = expected_match(sequence);
            let sentence = row["document_sentence_ordinal"].as_u64().unwrap() + 1;
            row["work_location"] = json!({"paragraph_start":1,"sentence":sentence});
            row
        });
        assert_eq!(
            group["rows"].as_array().unwrap(),
            &expected.collect::<Vec<_>>()
        );
    }

    let linked_hit = get("document=1&after=70&limit=1").await;
    assert_eq!(linked_hit["start"], 1);
    assert_eq!(
        linked_hit["groups"][0]["rows"][0],
        second["groups"][1]["rows"][1]
    );
}

#[tokio::test]
async fn submitted_runs_stream_bounded_previews_and_page_export_every_complete_match_once() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, SOURCE, "", Some(&identity)).await;
    let frames = updates(&app, &id).await;
    assert!(!frames.is_empty());
    assert_eq!(frames.last().unwrap()["patch"]["phase"], "complete");
    assert_eq!(frames[0]["reset"], true);
    let mut streamed = std::collections::HashSet::new();
    for frame in frames {
        assert_eq!(frame["id"], id);
        for rows in frame["append"].as_object().unwrap().values() {
            for row in rows.as_array().unwrap() {
                assert!(
                    streamed.insert(row["sequence"].as_u64().unwrap()),
                    "SSE appended the same occurrence twice"
                );
            }
        }
    }
    let snapshot = run_snapshot(&app, &id).await;
    assert_eq!(snapshot["counts"], json!({"phrase":42,"copula":42}));
    assert_eq!(snapshot["received"], 84);
    assert_eq!(snapshot["rows"]["phrase"].as_array().unwrap().len(), 30);
    assert_eq!(snapshot["rows"]["copula"].as_array().unwrap().len(), 30);
    for (pattern, offset) in [("phrase", 0), ("copula", 1)] {
        for (index, row) in snapshot["rows"][pattern]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            assert_eq!(*row, expected_match(index as u64 * 2 + offset));
        }
    }
    assert_eq!(streamed.len(), 60);
    let large_page = json_response(
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}/documents?pattern=phrase&continuous=1&limit=100"),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(large_page["rows"].as_array().unwrap().len(), 42);
    assert!(large_page["next"].is_null());
    let mut paged = Vec::new();
    let mut after = -1;
    loop {
        let page = json_response(request(&app, Method::GET, &format!("/api/questions/runs/{id}/documents?pattern=phrase&continuous=1&limit=13&after={after}"), None).await, StatusCode::OK).await;
        assert_eq!(page["matches_total"], 42);
        assert_eq!(page["start"], paged.len() as u64);
        assert_eq!(page["documents_total"], 2);
        assert_eq!(
            page["documents"][0],
            json!({"ordinal":0,"title":"A Study","author":"A","matches":35})
        );
        paged.extend(page["rows"].as_array().unwrap().iter().cloned());
        if let Some(next) = page["next"].as_i64() {
            after = next;
        } else {
            break;
        }
    }
    assert_eq!(paged.len(), 42);
    for (index, row) in paged.iter().enumerate() {
        assert_eq!(*row, expected_match(index as u64 * 2));
    }
    let scoped = json_response(
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}/documents?pattern=phrase&document=1&limit=30"),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(scoped["matches_total"], 7);
    assert_eq!(
        scoped["rows"],
        json!((35..42).map(|i| expected_match(i * 2)).collect::<Vec<_>>())
    );
    let response = request(
        &app,
        Method::GET,
        &format!("/api/questions/runs/{id}/export?pattern=phrase&order=original&document=0"),
        None,
    )
    .await;
    let direct = parse_export(&response.into_body().collect().await.unwrap().to_bytes());
    assert_eq!(direct.len(), 37);
    assert_eq!(direct[35]["data"]["sequence"], 68);
    assert_eq!(direct[36]["data"]["counters"]["matches_found"], 35);
    let query = "pattern=phrase&order=original&q=cat%20is&document=1";
    let selected = json_response(
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}/sorted-documents?{query}&start=5&limit=2"),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(selected["matches_total"], 7);
    assert_eq!(
        selected["rows"],
        json!([expected_match(80), expected_match(82)])
    );
    let response = request(
        &app,
        Method::GET,
        &format!("/api/questions/runs/{id}/export?{query}"),
        None,
    )
    .await;
    let records = parse_export(&response.into_body().collect().await.unwrap().to_bytes());
    assert_eq!(records.len(), 9);
    assert_eq!(records[0]["data"]["selection"]["q"], "cat is");
    for (record, seq) in records[1..8].iter().zip((70..84).step_by(2)) {
        assert_eq!(record["data"]["sequence"], seq);
    }
    assert_eq!(records[8]["data"]["counters"]["matches_found"], 7);
    let empty = json_response(
        request(
            &app,
            Method::GET,
            &format!(
                "/api/questions/runs/{id}/sorted-documents?pattern=phrase&order=match&q=absent"
            ),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(empty["matches_total"], 0);
    let bytes = export_bytes(&app, &id).await;
    let records = parse_export(&bytes);
    assert_eq!(records.len(), 86);
    assert!(
        records
            .iter()
            .all(|record| record["schema"] == "lingrep.question-results/v2")
    );
    assert_eq!(records.first().unwrap()["type"], "run");
    assert_eq!(records.last().unwrap()["type"], "complete");
    assert_eq!(
        records.last().unwrap()["data"]["counters"]["matches_found"],
        84
    );
    assert_eq!(records.iter().filter(|r| r["type"] == "run").count(), 1);
    assert_eq!(
        records.iter().filter(|r| r["type"] == "complete").count(),
        1
    );
    let compressed = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/questions/runs/{id}/export"))
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(compressed.status(), StatusCode::OK);
    assert_eq!(compressed.headers()[header::CONTENT_ENCODING], "gzip");
    let compressed = tokio::time::timeout(Duration::from_secs(5), compressed.into_body().collect())
        .await
        .unwrap()
        .unwrap()
        .to_bytes();
    assert!(
        compressed.len() < bytes.len() / 4,
        "{} compressed bytes of {}",
        compressed.len(),
        bytes.len()
    );
    let exported = records
        .iter()
        .filter(|r| r["type"] == "match")
        .collect::<Vec<_>>();
    assert_eq!(exported.len(), 84);
    for (sequence, record) in exported.into_iter().enumerate() {
        let mut expected = expected_match(sequence as u64);
        for side in ["left_context", "right_context"] {
            for token in expected[side].as_array_mut().unwrap() {
                token.as_object_mut().unwrap().remove("index");
            }
        }
        assert_eq!(record["data"], expected);
    }
}

#[tokio::test]
async fn pending_scope_survives_completion_and_saved_identity_mismatch_publishes_no_evidence() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let permit = store.coordinators.acquire_scan_permit().await;
    let condition = "@document.author = \"B\"";
    let id = submit(&app, SOURCE, condition, Some(&identity)).await;
    let pending = run_snapshot(&app, &id).await;
    assert_eq!(pending["phase"], "running");
    assert_eq!(pending["where"], condition);
    let response = request(
        &app,
        Method::GET,
        &format!("/api/questions/runs/{id}/export"),
        None,
    )
    .await;
    json_response(response, StatusCode::CONFLICT).await;
    drop(permit);
    let frames = updates(&app, &id).await;
    assert_eq!(
        frames.last().unwrap()["patch"]["where"]
            .as_str()
            .unwrap_or(condition),
        condition
    );
    let completed = run_snapshot(&app, &id).await;
    assert_eq!(completed["where"], condition);
    assert_eq!(completed["counts"], json!({"phrase":7,"copula":7}));
    assert!(
        completed["rows"]["phrase"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["document_ordinal"] == 1)
    );
    let mismatch = submit(&app, SOURCE, "", Some("different-analysis")).await;
    let frames = updates(&app, &mismatch).await;
    let failure = frames.last().unwrap();
    assert_eq!(failure["patch"]["phase"], "failed");
    assert_eq!(failure["patch"]["error_code"], "analysis_changed");
    assert!(
        failure["patch"]["error"]
            .as_str()
            .unwrap()
            .contains("corpus saved with this question")
    );
    assert!(failure["append"].as_object().unwrap().is_empty());
    json_response(
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{mismatch}/documents?pattern=phrase"),
            None,
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
}

#[tokio::test]
async fn evicted_and_absent_runs_return_gone_for_all_result_operations() {
    let (_fixture, store, _) = fixture(1);
    let app = lingrep_web::app_router(store);
    let evicted = submit(&app, SOURCE, "", None).await;
    updates(&app, &evicted).await;
    let replacement = submit(&app, SOURCE, "", None).await;
    updates(&app, &replacement).await;
    for id in [evicted, uuid::Uuid::new_v4().simple().to_string()] {
        for suffix in [
            "",
            "/events",
            "/documents?pattern=phrase",
            "/export",
            "/cancel",
        ] {
            let method = if suffix == "/cancel" {
                Method::POST
            } else {
                Method::GET
            };
            let error = json_response(
                request(
                    &app,
                    method,
                    &format!("/api/questions/runs/{id}{suffix}"),
                    None,
                )
                .await,
                StatusCode::GONE,
            )
            .await;
            assert!(error["error"].as_str().unwrap().contains("expired"));
        }
    }
}

#[tokio::test]
async fn submission_starts_an_unstarted_corpus_and_reports_preparation_failure() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("missing.jsonl");
    let context = Arc::new(ServerContext::new("/unused/question-test.dic").unwrap());
    let runtime = Arc::new(CorpusRuntime::new(context, &path).unwrap());
    let store = RequestStore::with_runtime(config(path), runtime);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, "p := [].", "", None).await;
    let frames = updates(&app, &id).await;
    assert_eq!(frames.last().unwrap()["patch"]["phase"], "failed");
    assert!(
        frames.last().unwrap()["patch"]["error"]
            .as_str()
            .unwrap()
            .contains("corpus")
    );
    store.coordinators.shutdown().await;
}

fn assert_surface_projection(row: &Value) {
    for side in ["tokens", "left_context", "right_context"] {
        for token in row[side].as_array().unwrap() {
            assert_eq!(
                token["attributes"],
                json!({"text":token["attributes"]["text"]}),
                "{side} included an attribute outside the accepted query projection"
            );
        }
    }
}

#[tokio::test]
async fn results_keep_the_available_projection_while_inspection_keeps_all_attributes() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store);
    let id = submit(
        &app,
        "p := [text=cat & !(dep.rel=nsubj)].",
        "",
        Some(&identity),
    )
    .await;
    for frame in updates(&app, &id).await {
        for rows in frame["append"].as_object().unwrap().values() {
            for row in rows.as_array().unwrap() {
                assert_surface_projection(row);
            }
        }
    }
    let snapshot = run_snapshot(&app, &id).await;
    assert_eq!(snapshot["phase"], "complete", "{snapshot}");
    for row in snapshot["rows"]["p"].as_array().unwrap() {
        assert_surface_projection(row);
    }
    let page = json_response(
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}/documents?pattern=p&continuous=1"),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    for row in page["rows"].as_array().unwrap() {
        assert_surface_projection(row);
    }
    let response = request(
        &app,
        Method::GET,
        &format!("/api/questions/runs/{id}/export"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = tokio::time::timeout(Duration::from_secs(5), response.into_body().collect())
        .await
        .unwrap()
        .unwrap()
        .to_bytes();
    let mut matches = 0;
    for line in String::from_utf8(bytes.to_vec()).unwrap().lines() {
        let record: Value = serde_json::from_str(line).unwrap();
        if record["type"] == "match" {
            assert_surface_projection(&record["data"]);
            matches += 1;
        }
    }
    assert_eq!(matches, 42);
    let inspected = json_response(
        request(
            &app,
            Method::GET,
            "/api/questions/data/default/tokens?sentence=0",
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        inspected["tokens"][0]["attributes"],
        json!({"text":"cat","lemma":"cat","upos":"NOUN"})
    );
}

#[tokio::test]
async fn aggregate_preview_budget_keeps_search_complete_with_paging_and_export() {
    let text = "猫".repeat(14 * 1024);
    let sentence = vec![TokenInfo::default().with_orth(&text).with_lemma("cat")];
    let (fixture, runtime) =
        crate::v6_support::runtime_fixture("large-question-preview", vec![sentence; 30]);
    let store = RequestStore::with_runtime(config(fixture.path.clone()), runtime);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, "first := [].\nsecond := [].", "", None).await;
    let frames = updates(&app, &id).await;
    let final_patch = &frames.last().unwrap()["patch"];
    assert_eq!(final_patch["phase"], "complete", "{final_patch}");
    let snapshot = run_snapshot(&app, &id).await;
    assert_eq!(snapshot["phase"], "complete");
    assert!(snapshot["error"].is_null());
    assert_eq!(snapshot["counts"], json!({"first":30,"second":30}));
    assert_eq!(snapshot["received"], 60);
    assert_eq!(snapshot["definitions"], json!(["first", "second"]));
    assert_eq!(snapshot["rows"]["first"].as_array().unwrap().len(), 30);
    assert!(snapshot["rows"].get("second").is_none());
    assert!(serde_json::to_vec(&snapshot["rows"]).unwrap().len() <= 4 * 1024 * 1024);
    let inspected = json_response(
        request(
            &app,
            Method::GET,
            "/api/questions/data/default/tokens?sentence=0",
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(inspected["tokens"][0]["attributes"]["text"], text);
    let page = json_response(
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}/documents?pattern=second&continuous=1&limit=30"),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(page["rows"].as_array().unwrap().len(), 30);
    let group_bytes = serde_json::to_vec(&page["rows"]).unwrap().len();
    assert!(group_bytes < 4 * 1024 * 1024);
    assert!(group_bytes * 2 > 4 * 1024 * 1024);
    let records = export_records(&app, &id).await;
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "match")
            .count(),
        60
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "complete")
            .count(),
        1
    );
    store.coordinators.shutdown().await;
}

#[tokio::test]
async fn unreferenced_large_attributes_do_not_block_projected_pages_or_complete_export() {
    let ordinary = vec![TokenInfo::default().with_orth("cat").with_lemma("cat")];
    let mut sentences = vec![ordinary; 16];
    sentences.push(vec![
        TokenInfo::default()
            .with_orth("cat")
            .with_lemma("x".repeat(1024 * 1024 + 1)),
    ]);
    let (fixture, runtime) = crate::v6_support::runtime_fixture("fat-unused-attribute", sentences);
    let store = RequestStore::with_runtime(config(fixture.path.clone()), runtime);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, "p := [text=cat].", "", None).await;
    let frames = updates(&app, &id).await;
    assert_eq!(frames.last().unwrap()["patch"]["phase"], "complete");
    let page = json_response(
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}/documents?pattern=p&continuous=1&after=15&limit=1"),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(page["rows"][0]["corpus_sentence_ordinal"], 16);
    assert_eq!(
        page["rows"][0]["tokens"][0]["attributes"],
        json!({"text":"cat"})
    );
    let inspection = request(
        &app,
        Method::GET,
        "/api/questions/data/default/tokens?sentence=16",
        None,
    )
    .await;
    assert_eq!(inspection.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let records = export_records(&app, &id).await;
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "match")
            .count(),
        17
    );
    assert_eq!(records.last().unwrap()["type"], "complete");
    for record in records.iter().filter(|record| record["type"] == "match") {
        assert_surface_projection(&record["data"]);
    }
    let selected = submit(&app, "p := [lemma~x | lemma=cat].", "", None).await;
    let frames = updates(&app, &selected).await;
    assert_eq!(frames.last().unwrap()["patch"]["phase"], "complete");
    let page = json_response(
        request(
            &app,
            Method::GET,
            &format!(
                "/api/questions/runs/{selected}/documents?pattern=p&continuous=1&after=14&limit=2"
            ),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(page["matches_total"], 17);
    assert_eq!(page["rows"][0]["surface"], "cat");
    assert_eq!(page["rows"][1]["corpus_sentence_ordinal"], 16);
    assert_eq!(page["rows"][1]["preview_omitted"], true);
    assert_eq!(page["rows"][1]["tokens"], json!([]));
    let records = export_records(&app, &selected).await;
    assert_eq!(records.len(), 19);
    assert_eq!(records.last().unwrap()["type"], "complete");
    assert_eq!(
        records[17]["data"]["tokens"][0]["attributes"],
        json!({"text":"cat","lemma":"x".repeat(1024 * 1024 + 1)}),
        "export writes the oversized example in full"
    );
    store.coordinators.shutdown().await;
}

async fn export_records(app: &Router, id: &str) -> Vec<Value> {
    parse_export(&export_bytes(app, id).await)
}

async fn export_bytes(app: &Router, id: &str) -> axum::body::Bytes {
    let response = request(
        app,
        Method::GET,
        &format!("/api/questions/runs/{id}/export"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    tokio::time::timeout(Duration::from_secs(5), response.into_body().collect())
        .await
        .unwrap()
        .unwrap()
        .to_bytes()
}

fn parse_export(bytes: &[u8]) -> Vec<Value> {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn zero_and_unavailable_measurements_in_preview_and_jsonl() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let source = "key: [$n]\nitem := [] measure count(match.words[lemma=cat]) as $n.";
    let id = submit(&app, source, "", Some(&identity)).await;
    let frames = updates(&app, &id).await;
    assert_eq!(frames.last().unwrap()["patch"]["phase"], "complete");
    let rows: Vec<_> = frames
        .iter()
        .filter_map(|frame| frame["append"]["item"].as_array())
        .flatten()
        .collect();
    let records = export_records(&app, &id).await;
    let exported: Vec<_> = records
        .iter()
        .filter(|r| r["type"] == "match")
        .map(|r| &r["data"])
        .collect();
    assert_eq!(rows.len(), 30);
    for (row, record) in rows.iter().zip(&exported[..rows.len()]) {
        for field in ["sequence", "graph_bindings", "key"] {
            assert_eq!(row.get(field), record.get(field));
        }
    }
    for (row, value) in rows.iter().zip([Some(1), Some(0), None]) {
        let status = if value.is_some() { "ok" } else { "unavailable" };
        assert_eq!(
            row["graph_bindings"],
            json!([{"binding_kind":"measure","name":"n","status":status,"value":value.map(f64::from)}])
        );
        if let Some(n) = value {
            assert_eq!(
                row["key"],
                json!([{"kind":"scalar","name":"$n","value":n.to_string()}])
            );
        } else {
            assert!(row.get("key").is_none());
        }
    }
    store.coordinators.shutdown().await;
}

#[tokio::test]
async fn a_complete_run_exports_an_oversized_example_outside_its_preview() {
    let mut sentences = vec![vec![TokenInfo::default().with_orth("cat").with_lemma("x")]; 30];
    sentences.push(vec![
        TokenInfo::default()
            .with_orth("cat")
            .with_lemma("x".repeat(3 * 1024 * 1024)),
    ]);
    let (fixture, runtime) = crate::v6_support::runtime_fixture("late-oversized", sentences);
    let store = RequestStore::with_runtime(config(fixture.path.clone()), runtime);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, "p := [lemma~x].", "", None).await;
    let frames = updates(&app, &id).await;
    assert_eq!(frames.last().unwrap()["patch"]["phase"], "complete");
    let records = export_records(&app, &id).await;
    let matches = records
        .iter()
        .filter(|record| record["type"] == "match")
        .collect::<Vec<_>>();
    assert_eq!(matches.len(), 31);
    assert_eq!(matches[30]["data"]["corpus_sentence_ordinal"], 30);
    assert_eq!(
        matches[30]["data"]["tokens"][0]["attributes"]["lemma"]
            .as_str()
            .unwrap()
            .len(),
        3 * 1024 * 1024
    );
    assert_eq!(records.last().unwrap()["type"], "complete");
    store.coordinators.shutdown().await;
}

#[tokio::test]
async fn an_omitted_example_keeps_its_position_in_stream_and_snapshot() {
    let mut sentences = vec![vec![
        TokenInfo::default()
            .with_orth("cat")
            .with_lemma("x".repeat(1024 * 1024 + 1)),
    ]];
    sentences.extend(vec![
        vec![
            TokenInfo::default().with_orth("cat").with_lemma("cat")
        ];
        20_000
    ]);
    let (fixture, runtime) = crate::v6_support::runtime_fixture("late-completion", sentences);
    let store = RequestStore::with_runtime(config(fixture.path.clone()), runtime);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, "p := [lemma~x].", "", None).await;
    let frames = updates(&app, &id).await;
    let (last, earlier) = frames.split_last().unwrap();
    assert_eq!(last["patch"]["phase"], "complete");
    for frame in earlier {
        assert!(
            frame["patch"]
                .get("phase")
                .is_none_or(|phase| phase == "running"),
            "{frame}"
        );
        assert!(frame["patch"]["error"].is_null(), "{frame}");
    }
    let view = store
        .coordinators
        .snapshot(&WorkbenchId::new(&id))
        .await
        .unwrap();
    assert_eq!(
        view.state.current_attempt().unwrap().phase,
        AttemptPhase::Completed,
        "the stream ended before the search did"
    );
    let snapshot = run_snapshot(&app, &id).await;
    assert_eq!(snapshot["phase"], "complete");
    assert!(snapshot["error"].is_null());
    assert_eq!(snapshot["counts"], json!({"p":1}));
    let row = &snapshot["rows"]["p"][0];
    assert_eq!(row["preview_omitted"], true);
    assert_eq!(row["sequence"], 0);
    assert!(
        frames.iter().any(|frame| frame["append"]["p"][0] == *row),
        "the same example address is sent over SSE"
    );
    let records = export_records(&app, &id).await;
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "match")
            .count(),
        1
    );
    assert_eq!(records.last().unwrap()["type"], "complete");
    store.coordinators.shutdown().await;
}

#[tokio::test]
async fn a_frequency_occurrence_is_located_by_sentence_and_roles_only_under_the_same_identity() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, SOURCE, "", Some(&identity)).await;
    assert_eq!(
        updates(&app, &id).await.last().unwrap()["patch"]["phase"],
        "complete"
    );
    let fingerprint = lingrep_web::patterns::web_catalog_fingerprint(SOURCE);
    let item = json!([{"name":"item","start":0,"end":1}]).to_string();
    let locate = |sentence: u64, roles: &str, analysis: &str, fingerprint: &str| {
        let app = app.clone();
        let query = serde_urlencoded::to_string([
            ("pattern", "phrase"),
            ("sentence", &sentence.to_string()),
            ("roles", roles),
            ("analysis", analysis),
            ("fingerprint", fingerprint),
        ])
        .unwrap();
        let path = format!("/api/questions/runs/{id}/occurrence?{query}");
        async move { request(&app, Method::GET, &path, None).await }
    };
    let found = json_response(
        locate(36, &item, &identity, &fingerprint).await,
        StatusCode::OK,
    )
    .await;
    let row = &json_response(
        request(
            &app,
            Method::GET,
            &format!(
                "/api/questions/runs/{id}/documents?pattern=phrase&document={}&after={}&limit=1",
                found["document"],
                found["sequence"].as_u64().unwrap() - 1
            ),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await["rows"][0];
    assert_eq!(row["sequence"], found["sequence"]);
    assert_eq!(row["corpus_sentence_ordinal"], 36);
    assert_eq!(row["document_ordinal"], 1);
    assert_eq!(row["captures"][0]["name"], "item");
    assert_eq!(row["captures"][0]["span"], json!({"start":0,"end":1}));

    let other = json!([{"name":"item","start":1,"end":2}]).to_string();
    json_response(
        locate(36, &other, &identity, &fingerprint).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    json_response(
        locate(36, &item, &"0".repeat(64), &fingerprint).await,
        StatusCode::CONFLICT,
    )
    .await;
    json_response(
        locate(36, &item, &identity, &"0".repeat(64)).await,
        StatusCode::CONFLICT,
    )
    .await;
    json_response(
        locate(36, "[{", &identity, &fingerprint).await,
        StatusCode::BAD_REQUEST,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_names_a_count_only_definition_searches_it() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let source = "key: [upos]\nevery := [].\nphrase := [lemma=cat] [text=is].\n";
    assert_eq!(
        lingrep_web::patterns::default_question_definition(source).as_deref(),
        Some("phrase")
    );
    let response = request(&app, Method::POST, "/api/questions/runs", Some(json!({"source":source,"dataset":"default","where":"","pattern":"every","expected_analysis_identity":identity}))).await;
    let id = json_response(response, StatusCode::OK).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let last = updates(&app, &id).await.pop().unwrap();
    assert_eq!(last["patch"]["phase"], "complete", "{last}");
    let snapshot = run_snapshot(&app, &id).await;
    assert_eq!(snapshot["definitions"], json!(["every"]));
    assert_eq!(snapshot["counts"], json!({"every": 126}));
}

#[tokio::test]
async fn empty_and_exact_page_exports_end_in_one_completion_record() {
    let sentence = vec![TokenInfo::default().with_orth("cat")];
    let (fixture, runtime) =
        crate::v6_support::runtime_fixture("export-boundaries", vec![sentence; 64]);
    let store = RequestStore::with_runtime(config(fixture.path.clone()), runtime);
    let app = lingrep_web::app_router(store);
    for (source, count) in [("p := [text=dog].", 0), ("p := [].", 64)] {
        let id = submit(&app, source, "", None).await;
        updates(&app, &id).await;
        let records = export_records(&app, &id).await;
        assert_eq!(records.len(), count + 2);
        assert_eq!(records[0]["type"], "run");
        assert!(records[1..=count].iter().all(|row| row["type"] == "match"));
        assert_eq!(records[count + 1]["type"], "complete");
        assert_eq!(
            records[count + 1]["data"]["counters"]["matches_found"],
            count
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_endpoints_complete_while_export_streams_are_paused() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, SOURCE, "", Some(&identity)).await;
    let frames = updates(&app, &id).await;
    assert_eq!(frames.last().unwrap()["patch"]["phase"], "complete");

    // Open two export streams (equal to READING_CONCURRENCY) and pause them mid-stream
    // after the first matches, once both have needed a read permit.
    let mut paused_exports = Vec::new();
    for _ in 0..2 {
        let response = request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}/export"),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body();
        let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&first).unwrap()["type"],
            "run"
        );
        let page = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(parse_export(&page)[0]["type"], "match");
        let mut bytes = first.to_vec();
        bytes.extend_from_slice(&page);
        paused_exports.push((bytes, body));
    }

    // While both export streams are paused between chunks, read endpoints must
    // still acquire reading permits without starving.
    let snapshot_response = tokio::time::timeout(
        Duration::from_secs(2),
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}"),
            None,
        ),
    )
    .await
    .expect("paused export streams must not starve concurrent read endpoints");
    let snapshot = json_response(snapshot_response, StatusCode::OK).await;
    assert_eq!(snapshot["counts"], json!({"phrase": 42, "copula": 42}));

    // Draining the paused exports afterward still yields the complete NDJSON stream.
    for (mut bytes, body) in paused_exports {
        let rest = tokio::time::timeout(Duration::from_secs(5), body.collect())
            .await
            .unwrap()
            .unwrap()
            .to_bytes();
        assert!(!rest.is_empty());
        bytes.extend_from_slice(&rest);
        let records = parse_export(&bytes);
        assert_eq!(records.len(), 86);
        for (sequence, record) in records[1..85].iter().enumerate() {
            assert_eq!(record["type"], "match");
            assert_eq!(record["data"]["sequence"], sequence);
        }
        assert_eq!(records[85]["type"], "complete");
    }
}

#[tokio::test]
async fn a_compile_failure_publishes_complete_cli_diagnostic_records() {
    let (_fixture, store, _) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, "p := [text=a].\np := [text=b].\n", "", None).await;
    let frames = updates(&app, &id).await;
    assert_eq!(frames.last().unwrap()["patch"]["phase"], "failed");
    let snapshot = run_snapshot(&app, &id).await;
    let diagnostics = snapshot["diagnostics"].as_array().unwrap();
    assert!(!diagnostics.is_empty(), "{snapshot}");
    let jsonl: String = diagnostics
        .iter()
        .map(|record| format!("{record}\n"))
        .collect();
    lingrep_cli_common::protocol::validate_diagnostic_jsonl(jsonl.as_bytes()).unwrap();
    for record in diagnostics {
        let typed: DiagnosticEnvelope = serde_json::from_value(record.clone()).unwrap();
        assert_eq!(serde_json::to_value(&typed).unwrap(), *record);
        let DiagnosticEvent::Diagnostic(data) = typed.event;
        assert_eq!(data.stage, DiagnosticStage::Catalog, "{record}");
        assert!(data.location.is_some(), "{record}");
    }
    assert!(
        diagnostics
            .iter()
            .any(|record| record["data"]["code"] == "DuplicateDefinition"
                && record["data"]["related_locations"][0]["location"]["line"] == 1),
        "{snapshot}"
    );
    store.coordinators.shutdown().await;
}

#[tokio::test]
async fn updates_survive_byte_splits_inside_utf8_and_event_boundaries() {
    let chunks = ": keep-alive\n\nevent: update\ndata: \"猫\"\n\n"
        .bytes()
        .map(|byte| Ok::<_, std::io::Error>(vec![byte]));
    let response = axum::response::Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(tokio_stream::iter(chunks)))
        .unwrap();
    assert_eq!(UpdateReader::new(response).rest().await, [json!("猫")]);
}

/// Reads `update` events from an open question SSE response one at a time.
struct UpdateReader {
    body: Body,
    buffered: Vec<u8>,
}

impl UpdateReader {
    fn new(response: axum::response::Response) -> Self {
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response.headers()["Content-Type"]
                .to_str()
                .unwrap()
                .starts_with("text/event-stream")
        );
        Self {
            body: response.into_body(),
            buffered: Vec::new(),
        }
    }

    async fn next(&mut self) -> Option<Value> {
        loop {
            if let Some(end) = self.buffered.windows(2).position(|pair| pair == b"\n\n") {
                let frame = std::str::from_utf8(&self.buffered[..end]).unwrap();
                let field = |prefix: &str| {
                    frame
                        .lines()
                        .find_map(|line| line.strip_prefix(prefix))
                        .map(str::trim)
                };
                let event = field("event:");
                let data = field("data:");
                let update = if event.is_none() && data.is_none() {
                    None
                } else {
                    assert_eq!(event, Some("update"), "{frame}");
                    Some(serde_json::from_str(data.unwrap()).unwrap())
                };
                self.buffered.drain(..end + 2);
                if update.is_some() {
                    return update;
                }
                continue;
            }
            let frame = tokio::time::timeout(Duration::from_secs(5), self.body.frame())
                .await
                .expect("question SSE must produce a frame")?
                .unwrap();
            if let Ok(data) = frame.into_data() {
                self.buffered.extend_from_slice(&data);
            }
        }
    }

    async fn rest(mut self) -> Vec<Value> {
        let mut frames = Vec::new();
        while let Some(frame) = self.next().await {
            frames.push(frame);
        }
        assert!(self.buffered.is_empty(), "incomplete question event at EOF");
        frames
    }
}

/// Replaces every frame's `patch.version` with `"<version>"` after checking
/// that the versions strictly increase.
fn without_versions(frames: &[Value]) -> Vec<Value> {
    let versions: Vec<u64> = frames
        .iter()
        .map(|frame| frame["patch"]["version"].as_u64().unwrap())
        .collect();
    assert!(versions.is_sorted_by(|a, b| a < b), "{versions:?}");
    frames
        .iter()
        .cloned()
        .map(|mut frame| {
            frame["patch"]["version"] = json!("<version>");
            frame
        })
        .collect()
}

/// The snapshot a client holds after applying `frames` in order: a reset
/// replaces the whole snapshot, a patch replaces its top-level fields, and an
/// append extends each pattern's rows.
fn fold_updates(frames: &[Value]) -> Value {
    frames.iter().fold(json!({}), |mut state, frame| {
        if frame["reset"] == true {
            state = json!({"rows":{}});
        }
        for (key, value) in frame["patch"].as_object().unwrap() {
            state[key] = value.clone();
        }
        for (pattern, rows) in frame["append"].as_object().unwrap() {
            let held = state["rows"][pattern]
                .as_array()
                .cloned()
                .unwrap_or_default();
            state["rows"][pattern] = json!([held, rows.as_array().unwrap().clone()].concat());
        }
        state
    })
}

async fn run_snapshot(app: &Router, id: &str) -> Value {
    json_response(
        request(app, Method::GET, &format!("/api/questions/runs/{id}"), None).await,
        StatusCode::OK,
    )
    .await
}

/// A queued run's first frame, with its version replaced.
fn queued_frame(id: &str, identity: &str) -> Value {
    json!({
        "id": id,
        "reset": true,
        "patch": {
            "id": id, "phase": "running", "source": SOURCE, "dataset": "default", "where": "",
            "counts": {}, "definitions": [], "received": 0, "version": "<version>",
            "error": null, "error_code": null, "diagnostics": [], "notices": [],
            "contract_run": {"analysis_identity": identity, "selection": {}}
        },
        "append": {}
    })
}

#[tokio::test]
async fn a_streamed_run_resets_then_patches_changed_fields_and_appends_new_rows() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let permit = store.coordinators.acquire_scan_permit().await;
    let id = submit(&app, SOURCE, "", None).await;
    let mut reader = UpdateReader::new(
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}/events"),
            None,
        )
        .await,
    );
    let first = reader.next().await.unwrap();
    assert_eq!(
        without_versions(std::slice::from_ref(&first)),
        [queued_frame(&id, &identity)]
    );
    drop(permit);
    let frames = [vec![first], reader.rest().await].concat();
    let last = frames.last().unwrap();
    assert_eq!(last["patch"]["phase"], "complete", "{last}");

    for (index, frame) in frames.iter().enumerate().skip(1) {
        let held = fold_updates(&frames[..index]);
        assert_eq!(frame["id"], id);
        assert_eq!(frame["reset"], false);
        for (key, value) in frame["patch"].as_object().unwrap() {
            assert!(
                key == "version" || held.get(key) != Some(value),
                "{key} in {frame}"
            );
        }
        for (pattern, rows) in frame["append"].as_object().unwrap() {
            let rows = rows.as_array().unwrap();
            assert!(!rows.is_empty(), "{frame}");
            let seen = held["rows"][pattern]
                .as_array()
                .cloned()
                .unwrap_or_default();
            assert!(
                rows.iter()
                    .all(|row| !seen.iter().any(|old| old["sequence"] == row["sequence"]))
            );
        }
    }
    let mut folded = fold_updates(&frames);
    let mut snapshot = run_snapshot(&app, &id).await;
    folded["version"] = json!(null);
    snapshot["version"] = json!(null);
    assert_eq!(folded, snapshot);
    store.coordinators.shutdown().await;
}

#[tokio::test]
async fn a_subscriber_to_a_completed_run_receives_one_reset_holding_the_snapshot() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, SOURCE, "", None).await;
    updates(&app, &id).await;
    let frames = updates(&app, &id).await;
    let mut snapshot = run_snapshot(&app, &id).await;
    let rows = snapshot.as_object_mut().unwrap().remove("rows").unwrap();
    snapshot["version"] = json!("<version>");
    assert_eq!(
        without_versions(&frames),
        [json!({"id":id,"reset":true,"patch":snapshot,"append":rows})]
    );
    assert_eq!(
        snapshot,
        json!({
            "id": id, "phase": "complete", "source": SOURCE, "dataset": "default", "where": "",
            "counts": {"copula": 42, "phrase": 42}, "definitions": ["phrase", "copula"],
            "received": 84, "version": "<version>", "error": null, "error_code": null,
            "diagnostics": [], "notices": [], "contract_run": {"analysis_identity": identity, "selection": {}}
        })
    );
    assert_eq!(
        rows,
        json!({
            "phrase": (0..30).map(|n| expected_match(2 * n)).collect::<Vec<_>>(),
            "copula": (0..30).map(|n| expected_match(2 * n + 1)).collect::<Vec<_>>(),
        })
    );
    store.coordinators.shutdown().await;
}

#[tokio::test]
async fn a_compile_failure_streams_one_reset_with_its_diagnostics() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let source = "p := [text=a].\np := [text=b].\n";
    let id = submit(&app, source, "", None).await;
    updates(&app, &id).await;
    let frames = without_versions(&updates(&app, &id).await);
    let diagnostics = run_snapshot(&app, &id).await["diagnostics"].clone();
    assert_eq!(diagnostics.as_array().unwrap().len(), 1, "{diagnostics}");
    let error = frames[0]["patch"]["error"].clone();
    assert!(error.as_str().unwrap().contains('p'), "{error}");
    assert_eq!(
        frames,
        [json!({
            "id": id,
            "reset": true,
            "patch": {
                "id": id, "phase": "failed", "source": source, "dataset": "default", "where": "",
                "counts": {}, "definitions": [], "received": 0, "version": "<version>",
                "error": error, "error_code": null, "diagnostics": diagnostics, "notices": [],
                "contract_run": {"analysis_identity": identity, "selection": {}}
            },
            "append": {}
        })]
    );
    store.coordinators.shutdown().await;
}

#[tokio::test]
async fn a_cancelled_queued_run_patches_its_phase_and_ends_the_stream() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let permit = store.coordinators.acquire_scan_permit().await;
    let id = submit(&app, SOURCE, "", None).await;
    let mut reader = UpdateReader::new(
        request(
            &app,
            Method::GET,
            &format!("/api/questions/runs/{id}/events"),
            None,
        )
        .await,
    );
    let first = reader.next().await.unwrap();
    let cancelled = json_response(
        request(
            &app,
            Method::POST,
            &format!("/api/questions/runs/{id}/cancel"),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(cancelled, json!({"cancelled":true}));
    let frames = [vec![first], reader.rest().await].concat();
    assert_eq!(
        without_versions(&frames),
        [
            queued_frame(&id, &identity),
            json!({
                "id": id,
                "reset": false,
                "patch": {"phase": "cancelled", "version": "<version>"},
                "append": {}
            })
        ]
    );
    drop(permit);
    store.coordinators.shutdown().await;
}

#[tokio::test]
async fn a_stream_whose_run_was_replaced_ends_with_a_failed_patch() {
    let (_fixture, store, _) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let permit = store.coordinators.acquire_scan_permit().await;
    let id = submit(&app, SOURCE, "", None).await;
    let response = request(
        &app,
        Method::GET,
        &format!("/api/questions/runs/{id}/events"),
        None,
    )
    .await;
    let workbench = WorkbenchId::new(&id);
    let slot = store.corpora.resolve(Some("default")).unwrap();
    let revision = store
        .coordinators
        .accept_revision(
            workbench.clone(),
            slot,
            RevisionRequest {
                source: SOURCE.into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        without_versions(&collect_updates(response).await),
        [json!({
            "id": id,
            "reset": false,
            "patch": {
                "phase": "failed",
                "error": "This run was replaced. Run the saved question again.",
                "version": "<version>"
            },
            "append": {}
        })]
    );
    assert!(
        store
            .coordinators
            .cancel(&workbench, revision)
            .await
            .unwrap()
    );
    drop(permit);
}

/// `question-ui/run-snapshot.json` is the snapshot of this run with its
/// `id` and `analysis_identity` replaced; `run-snapshot.test.mjs` parses it.
#[tokio::test]
async fn a_completed_run_snapshot_is_the_question_ui_fixture() {
    let (_fixture, store, _) = fixture(8);
    let app = lingrep_web::app_router(store.clone());
    let id = submit(&app, SOURCE, "@document.author = \"B\"", None).await;
    updates(&app, &id).await;
    let mut snapshot = run_snapshot(&app, &id).await;
    snapshot["id"] = json!("run");
    snapshot["version"] = json!(1);
    snapshot["contract_run"]["analysis_identity"] = json!("0".repeat(64));
    let fixture: Value =
        serde_json::from_str(include_str!("../../question-ui/run-snapshot.json")).unwrap();
    assert_eq!(snapshot, fixture, "{snapshot:#}");
    store.coordinators.shutdown().await;
}

#[test]
fn the_page_saves_a_question_file_equal_to_its_v1_record_once_read() {
    use lingrep_cli_common::protocol::question::Question;
    let saved = Question::from_json(include_bytes!("../../question-ui/question-v2.json")).unwrap();
    let v1 = Question::from_json(include_bytes!("../../question-ui/question-v1.json")).unwrap();
    assert_eq!(saved, v1);
    assert_eq!(saved.catalog.pattern.as_deref(), Some("near"));
    assert_eq!(saved.corpus.unwrap().document, Some(3));
    assert_eq!(saved.vectors_blake3, Some("a".repeat(64)));
    assert_eq!(saved.presentation.unwrap()["lines"], 20);
}

#[tokio::test]
async fn differences_follow_names_and_capture_paths_beyond_the_preview() {
    let (_fixture, store, identity) = fixture(8);
    let app = lingrep_web::app_router(store);
    let id = submit(&app, SOURCE, "", Some(&identity)).await;
    updates(&app, &id).await;
    for (name, changed) in [("item", 0), ("other", 42)] {
        let source = format!(
            "pattern copula := [text=is].\n{}",
            SOURCE
                .replace("pattern copula := [text=is].", "")
                .replace("item", name)
        );
        let other = submit(&app, &source, "", Some(&identity)).await;
        updates(&app, &other).await;
        let diff = json_response(
            request(
                &app,
                Method::GET,
                &format!("/api/questions/runs/{other}/difference?baseline={id}&offset=80"),
                None,
            )
            .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(diff["gained"], changed);
        assert_eq!(diff["lost"], changed);
        assert_eq!(
            diff["rows"].as_array().unwrap().len(),
            if changed == 0 { 0 } else { 4 }
        );
    }
}
