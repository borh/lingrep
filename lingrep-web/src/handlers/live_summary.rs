use std::path::PathBuf;
use std::time::Duration;

use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use lingrep_cli_common::protocol::parse_query_jsonl;
use lingrep_cli_common::protocol::query::{
    Coverage, OverlapsReport, QueryEvent, QueryMode, RunCorpus, Termination,
};
use lingrep_core::fsm::policy_program::Overlaps;
use serde::Deserialize;

use crate::ling_invocation::{LingInvocation, LingOutput, LingRunError, program, run_ling};
use crate::search_scope::SearchScope;
use crate::state::RequestStore;

const OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

pub fn routes() -> Router<RequestStore> {
    Router::new().route("/summary", post(summary))
}

#[derive(Deserialize)]
struct Request {
    source: String,
    definition: String,
    corpus: Option<String>,
    search_scope: Option<String>,
    overlaps: Option<String>,
}

fn failure(status: StatusCode, code: &'static str) -> Response {
    (status, Json(serde_json::json!({"error": code}))).into_response()
}

async fn summary(State(store): State<RequestStore>, Json(request): Json<Request>) -> Response {
    let Some(permit) = store.coordinators.try_acquire_scan_permit() else {
        return failure(StatusCode::TOO_MANY_REQUESTS, "summary_busy");
    };
    let source = request.source.clone();
    let (permit, compiled) = match store
        .coordinators
        .pattern_task(move || {
            let compiled = crate::patterns::compile_web_pattern(&source).map(|compiled| {
                let fingerprint =
                    crate::patterns::compiled_catalog_fingerprint(&source, &compiled.matcher);
                (compiled, fingerprint)
            });
            (permit, compiled)
        })
        .await
    {
        Ok(result) => result,
        Err(crate::coordinator::PatternTaskError::Busy) => {
            return failure(StatusCode::TOO_MANY_REQUESTS, "summary_busy");
        }
        Err(error) => return super::pattern_task_error(error),
    };
    let Ok((compiled, fingerprint)) = compiled else {
        return failure(StatusCode::UNPROCESSABLE_ENTITY, "invalid_source");
    };
    if !compiled
        .capture_key_edits
        .iter()
        .any(|edit| edit.definition == request.definition)
    {
        return failure(StatusCode::UNPROCESSABLE_ENTITY, "unsupported_key");
    }
    let Ok(scope) = SearchScope::parse(request.search_scope.as_deref()) else {
        return failure(StatusCode::BAD_REQUEST, "invalid_scope");
    };
    let Some(slot) = store.corpora.resolve(request.corpus.as_deref()) else {
        return failure(StatusCode::NOT_FOUND, "unknown_corpus");
    };
    slot.runtime.start_or_observe().await;
    let Some(ready) = slot.runtime.ready().await else {
        return failure(StatusCode::CONFLICT, "corpus_not_ready");
    };
    let clause = match scope_clause(&ready, &scope).await {
        Ok(clause) => clause,
        Err((status, code)) => return failure(status, code),
    };
    let Ok(artifact) = std::fs::canonicalize(ready.artifact.directory()) else {
        return failure(StatusCode::CONFLICT, "corpus_unavailable");
    };
    let identity = lingrep_corpus::format_identity(ready.artifact.analysis_identity().as_bytes());
    let source_identity =
        lingrep_corpus::format_identity(ready.artifact.source_identity().as_bytes());
    let Ok(program) = std::env::current_exe().and_then(|path| program(&path)) else {
        return failure(StatusCode::BAD_GATEWAY, "summary_failed");
    };
    match summarize_admitted(
        permit,
        program,
        request.source,
        artifact,
        clause,
        crate::snapshot::overlaps_of_form(request.overlaps.as_deref()),
        identity,
        source_identity,
        fingerprint,
    )
    .await
    {
        Ok(output) => (
            [
                (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            output,
        )
            .into_response(),
        Err(error) => {
            tracing::warn!(%error, "live summary failed");
            failure(StatusCode::BAD_GATEWAY, "summary_failed")
        }
    }
}

async fn summarize_admitted(
    permit: tokio::sync::OwnedSemaphorePermit,
    program: PathBuf,
    source: String,
    artifact: PathBuf,
    clause: Option<String>,
    overlaps: Overlaps,
    identity: String,
    source_identity: String,
    fingerprint: String,
) -> Result<Vec<u8>, LingRunError> {
    let _permit = permit;
    run(
        program,
        source,
        artifact,
        clause,
        overlaps,
        &identity,
        &source_identity,
        &fingerprint,
    )
    .await
}

/// The `--where` clause that selects `scope` in `ready`, or `None` for the
/// whole corpus.
pub(super) async fn scope_clause(
    ready: &crate::corpus_runtime::ReadyCorpus,
    scope: &SearchScope,
) -> Result<Option<String>, (StatusCode, &'static str)> {
    let unsupported = (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_scope");
    if scope.selects_every_section() {
        return scope.where_clause(&[]).map_err(|_| unsupported);
    }
    let unavailable = (StatusCode::CONFLICT, "corpus_unavailable");
    let provenance = ready.provenance().await.map_err(|_| unavailable)?;
    let labels = provenance
        .section_coverage(lingrep_corpus::MAX_SECTION_LABELS)
        .await
        .map_err(|_| unavailable)?;
    let all = labels
        .into_iter()
        .map(|label| label.label)
        .collect::<Vec<_>>();
    scope.where_clause(&all).map_err(|_| unsupported)
}

async fn run(
    program: PathBuf,
    source: String,
    artifact: PathBuf,
    clause: Option<String>,
    overlaps: Overlaps,
    identity: &str,
    source_identity: &str,
    fingerprint: &str,
) -> Result<Vec<u8>, LingRunError> {
    let directory = tempfile::tempdir().map_err(LingRunError::Io)?;
    std::fs::write(directory.path().join("query.lx"), source).map_err(LingRunError::Io)?;
    let invocation = LingInvocation::new(["summarize", "--json"])
        .setting("--patterns", "query.lx")
        .setting("--top", "50")
        .server_limits()
        .option("--corpus", artifact)
        .vectors()
        .scope(clause.as_deref())
        .overlaps(overlaps);
    let stdout = run_ling(
        &program,
        directory.path(),
        &invocation,
        LingOutput::Capture(OUTPUT_BYTES),
        tokio::time::Instant::now() + Duration::from_secs(120),
    )
    .await?;
    validate(
        &stdout,
        identity,
        source_identity,
        fingerprint,
        overlaps,
        clause.as_deref(),
    )?;
    Ok(stdout)
}

fn validate(
    bytes: &[u8],
    identity: &str,
    source_identity: &str,
    fingerprint: &str,
    overlaps: Overlaps,
    clause: Option<&str>,
) -> Result<(), LingRunError> {
    let events = parse_query_jsonl(bytes).map_err(|_| LingRunError::Protocol)?;
    let accepted = events.iter().all(|envelope| match &envelope.event {
        QueryEvent::Run(run) => {
            run.mode == QueryMode::Summarize
                && run.catalog_fingerprint == fingerprint
                && run.overlaps == OverlapsReport::of(overlaps)
                && run.matcher_semantics_identity == lingrep_core::fsm::MATCHER_SEMANTICS_IDENTITY
                && matches!(
                    &run.corpus,
                    RunCorpus::Prepared { source_identity: source, analysis_identity: analysis }
                        if source == source_identity && analysis == identity
                )
        }
        QueryEvent::Definition(_) | QueryEvent::Summary(_) => true,
        QueryEvent::Complete(complete) => {
            complete.coverage == Coverage::Full
                && complete.termination == Termination::Eof
                && complete.scope.as_ref().map(|scope| scope.clause.as_str()) == clause
        }
        QueryEvent::Match(_)
        | QueryEvent::Document(_)
        | QueryEvent::Section(_)
        | QueryEvent::MetadataValue(_) => false,
    });
    if accepted {
        Ok(())
    } else {
        Err(LingRunError::Protocol)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// `ling summarize --json` output over a three-sentence prepared corpus,
    /// with its identities replaced by `identity` and `fingerprint`.
    fn records(identity: &str, fingerprint: &str) -> Vec<Value> {
        let mut records: Vec<Value> = include_str!("../../tests/fixtures/ling/summarize.jsonl")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        for record in &mut records {
            let data = &mut record["data"];
            if data.get("analysis_identity").is_some() {
                data["analysis_identity"] = json!(identity);
                data["source_identity"] = json!("source");
            }
            if data.get("catalog_fingerprint").is_some() {
                data["catalog_fingerprint"] = json!(fingerprint);
                data["matcher_semantics_identity"] =
                    json!(lingrep_core::fsm::MATCHER_SEMANTICS_IDENTITY);
            }
        }
        records
    }

    fn wire(records: &[Value]) -> Vec<u8> {
        records
            .iter()
            .map(|value| format!("{value}\n"))
            .collect::<String>()
            .into_bytes()
    }

    #[tokio::test]
    async fn a_document_scope_is_not_translated_to_the_whole_corpus() {
        let (_directory, ready) = crate::corpus_runtime::test_ready_corpus(vec![vec![
            lingrep_core::token_match::TokenInfo::default().with_orth("猫"),
        ]]);
        assert_eq!(
            scope_clause(&ready, &SearchScope::Document(0)).await,
            Err((StatusCode::UNPROCESSABLE_ENTITY, "unsupported_scope"))
        );
    }

    #[hegel::test(test_cases = 50, derandomize = true)]
    fn summary_publication_requires_matching_complete_records(tc: hegel::TestCase) {
        use hegel::generators as g;
        let identity = format!("{:064x}", tc.draw(g::integers::<u64>()));
        let fingerprint = format!("{:064x}", tc.draw(g::integers::<u64>()));
        let valid = records(&identity, &fingerprint);
        let accepted = |records: &[Value], overlaps| match validate(
            &wire(records),
            &identity,
            "source",
            &fingerprint,
            overlaps,
            None,
        ) {
            Ok(()) => true,
            Err(LingRunError::Protocol) => false,
            Err(error) => panic!("{error}"),
        };
        assert!(accepted(&valid, Overlaps::Catalog));
        let mut kept = valid.clone();
        kept[0]["data"]["overlaps"] = json!("keep");
        for (records, overlaps, expected) in [
            (&kept, Overlaps::Keep, true),
            (&kept, Overlaps::Catalog, false),
            (&kept, Overlaps::Longest, false),
            (&valid, Overlaps::Keep, false),
        ] {
            assert_eq!(accepted(records, overlaps), expected, "{overlaps:?}");
        }
        for (index, field) in [
            (0, "mode"),
            (0, "analysis_identity"),
            (0, "source_identity"),
            (0, "catalog_fingerprint"),
            (0, "matcher_semantics_identity"),
            (4, "analysis_identity"),
            (4, "source_identity"),
            (4, "coverage"),
            (4, "termination"),
        ] {
            let mut invalid = valid.clone();
            invalid[index]["data"][field] = json!("incompatible");
            assert!(!accepted(&invalid, Overlaps::Catalog), "{field}");
        }
        for invalid in [
            vec![],
            valid[..4].to_vec(),
            vec![valid[2].clone(), valid[0].clone(), valid[4].clone()],
            vec![valid[0].clone(), valid[4].clone(), valid[4].clone()],
            vec![
                valid[0].clone(),
                valid[2].clone(),
                valid[1].clone(),
                valid[4].clone(),
            ],
        ] {
            assert!(!accepted(&invalid, Overlaps::Catalog));
        }
    }

    #[hegel::test(test_cases = 50, derandomize = true)]
    fn section_scope_clauses_preserve_unlabelled_and_overlapping_admission(tc: hegel::TestCase) {
        use hegel::generators as g;
        use lingrep_core::scope::{ScopeClause, Verdict};
        let all = if tc.draw(g::booleans()) {
            vec![]
        } else {
            vec![
                "methods".to_owned(),
                "方法 😀,結果".to_owned(),
                format!("s{}", tc.draw(g::integers::<u64>())),
            ]
        };
        let selected = all
            .iter()
            .filter(|_| tc.draw(g::booleans()))
            .cloned()
            .collect::<Vec<_>>();
        let scope = SearchScope::filter(
            tc.draw(g::booleans()).then_some(selected),
            tc.draw(g::booleans()),
            None,
        );
        let clause = scope
            .where_clause(&all)
            .unwrap()
            .map(|source| ScopeClause::parse(&source).unwrap());
        for mask in 0..(1 << all.len()) {
            let active = all
                .iter()
                .enumerate()
                .filter(|(index, _)| mask & (1 << index) != 0)
                .map(|(_, label)| label.clone())
                .collect::<Vec<_>>();
            let expected = if active.is_empty() {
                scope.include_unlabelled()
            } else {
                scope
                    .included_sections()
                    .is_none_or(|selected| active.iter().any(|label| selected.contains(label)))
            };
            let actual = clause.as_ref().is_none_or(|clause| {
                clause.evaluate_sentence(
                    &Default::default(),
                    &Default::default(),
                    active.as_slice(),
                    &Default::default(),
                ) == Verdict::Admitted
            });
            assert_eq!(actual, expected, "{scope:?} {active:?}");
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn overflowing_summary_children_are_killed_and_reaped() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("writer.py");
        std::fs::write(&program, "#!/usr/bin/env python3\nimport os,pathlib,sys,time\npathlib.Path(__file__).with_suffix('.pid').write_text(str(os.getpid()))\ntry:\n sys.stdout.write('x' * 20000000)\n sys.stdout.flush()\nexcept BrokenPipeError:\n time.sleep(30)\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let start = std::time::Instant::now();
        assert!(
            run(
                program.clone(),
                "p := [].".into(),
                directory.path().to_path_buf(),
                None,
                Overlaps::Catalog,
                "identity",
                "source",
                "fingerprint"
            )
            .await
            .is_err()
        );
        assert!(start.elapsed() < Duration::from_secs(10));
        let pid = std::fs::read_to_string(program.with_extension("pid")).unwrap();
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    }
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_killed_summary_child_leaves_no_temporary_directory() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("spiller.py");
        std::fs::write(&program, "#!/usr/bin/env python3\nimport pathlib,sys,tempfile,time\npathlib.Path(__file__).with_suffix('.spill').write_text(tempfile.mkdtemp())\ntry:\n sys.stdout.write('x' * 20000000)\n sys.stdout.flush()\nexcept BrokenPipeError:\n time.sleep(30)\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            run(
                program.clone(),
                "p := [].".into(),
                directory.path().to_path_buf(),
                None,
                Overlaps::Catalog,
                "identity",
                "source",
                "fingerprint"
            )
            .await
            .is_err()
        );
        let spill =
            PathBuf::from(std::fs::read_to_string(program.with_extension("spill")).unwrap());
        let left = spill.exists();
        let _ = std::fs::remove_dir_all(&spill);
        assert!(!left, "{} outlived the request", spill.display());
    }
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_dropped_summary_request_kills_its_child_and_frees_the_scan_permit() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("sleeper.py");
        std::fs::write(&program, "#!/usr/bin/env python3\nimport os,pathlib,time\npathlib.Path(__file__).with_suffix('.pid').write_text(str(os.getpid()))\ntime.sleep(60)\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let pid_file = program.with_extension("pid");
        let registry = crate::coordinator::CoordinatorRegistry::new(1);
        let permit = registry.try_acquire_scan_permit().unwrap();
        let request = tokio::spawn(summarize_admitted(
            permit,
            program.clone(),
            "p := [].".into(),
            directory.path().to_path_buf(),
            None,
            Overlaps::Catalog,
            "identity".into(),
            "source".into(),
            "fingerprint".into(),
        ));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !pid_file.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the summary child did not start"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert!(registry.try_acquire_scan_permit().is_none());
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        let permit = tokio::time::timeout(Duration::from_secs(1), registry.acquire_scan_permit())
            .await
            .expect("the scan permit is released once the request is dropped");
        drop(permit);
        let process = std::path::PathBuf::from(format!("/proc/{pid}"));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while process.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "summary child {pid} is still running after the request was dropped"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_summary_child_receives_the_catalog_corpus_scope_and_overlaps() {
        let directory = tempfile::tempdir().unwrap();
        let (program, log) = argv_recorder(directory.path());
        let result = run(
            program,
            "p := [].".into(),
            directory.path().join("unit.lingcorpus"),
            Some("@document.year >= 1940".into()),
            Overlaps::Keep,
            "identity",
            "source",
            "fingerprint",
        )
        .await;
        assert!(result.is_err(), "an empty stream is not a summary");
        let corpus = directory.path().join("unit.lingcorpus");
        assert_eq!(
            recorded_argv(&log),
            [json!([
                true,
                "summarize",
                "--json",
                "--patterns",
                "query.lx",
                "--top",
                "50",
                "--workers",
                "8",
                "--max-temp-bytes",
                "1073741824",
                "--corpus",
                corpus.to_str().unwrap(),
                "--where",
                "@document.year >= 1940",
                "--overlaps",
                "keep",
            ])]
        );
    }

    /// A program that appends, per run, whether `TMPDIR` is its working
    /// directory followed by its arguments, as one JSON array per line.
    #[cfg(target_os = "linux")]
    pub(crate) fn argv_recorder(directory: &std::path::Path) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let program = directory.join("recorder.py");
        let log = directory.join("argv.jsonl");
        std::fs::write(
            &program,
            format!(
                "#!/usr/bin/env python3\nimport json,os,sys\nwith open({:?}, 'a') as log:\n log.write(json.dumps([os.environ.get('TMPDIR') == os.getcwd(), *sys.argv[1:]]) + '\\n')\n",
                log.to_str().unwrap()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        (program, log)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn recorded_argv(log: &std::path::Path) -> Vec<Value> {
        std::fs::read_to_string(log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}
