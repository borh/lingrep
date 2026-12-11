use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use compact_str::CompactString;
use lingrep_core::corpus::SentenceId;
use lingrep_core::execution::{
    CancellationFlag, ExecutionError, OversizedSentenceOmissions, RunOutcome,
};

use crate::coordinator::{BoundScan, ScanSetupError, SnapshotLookupError};
use crate::corpus_context::{corpus_display_name, identity_digest};
use crate::export::sink::{ExportScanData, ExportSink};
use crate::export::workbook::{AboutMeta, WorkbookLocale, build_workbook};
use crate::patterns::compile_web_pattern;
use crate::provenance_view::section_labels;
use crate::revision::{RevisionId, WorkbenchId};
use crate::snapshot::RunOptions;
use crate::state::RequestStore;

use super::{BoundProvenance, read_provenance};

/// Global row cap across every pattern sheet. Past it the scan keeps counting
/// matches but stops appending rows, so the concordance is bounded while the
/// About counts stay truthful.
const MAX_EXPORT_ROWS: usize = 100_000;
/// The fewest rows a pattern's sheet may hold before [`MAX_EXPORT_ROWS`] ends the export.
const MIN_EXPORT_ROWS_PER_PATTERN: usize = 20;

/// An equal share of [`MAX_EXPORT_ROWS`], so that rows are filled in corpus order without a
/// frequent pattern taking the rows of a rare one.
fn export_rows_per_pattern(patterns: usize) -> usize {
    (MAX_EXPORT_ROWS / patterns.max(1)).max(MIN_EXPORT_ROWS_PER_PATTERN)
}
/// Per-field character cap the sink applies to left/key/right, bounding retained
/// memory. A whole sentence is normally far under this.
// Practical per-field cap chosen from the peak-RSS measurement in
// docs/PERFORMANCE_REQUIREMENTS.md — generous for any real whole-sentence KWIC
// context while keeping the worst-case export memory bounded.
const EXPORT_KWIC_CHAR_CAP: usize = 256;
const PROVENANCE_CHUNK: usize = 1_024;

/// Typed failure of the blocking export scan. `CacheCorruption` routes through
/// the runtime invalidator exactly like the display/inspection decode path;
/// `Cancelled` never yields a workbook.
#[derive(Debug)]
pub(crate) enum ExportScanError {
    Compile(String),
    Bind(String),
    CacheCorruption,
    Sink(String),
    Cancelled,
}

pub fn routes() -> Router<RequestStore> {
    Router::new().route("/export/{workbench_id}/{revision}", get(export))
}

/// Pure mapping of the executor outcome to an export result. Factored out so the
/// "Cancelled never yields data" / "cache error → corruption" invariants are
/// unit-testable without a live cache.
fn classify_outcome(
    outcome: Result<RunOutcome, ExecutionError>,
    sink: ExportSink,
) -> Result<ExportScanData, ExportScanError> {
    match outcome {
        Ok(RunOutcome::Completed(_)) => Ok(sink.finish()),
        Ok(RunOutcome::Cancelled(_)) => Err(ExportScanError::Cancelled),
        Err(ExecutionError::Cache(error))
            if error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<lingrep_corpus::CorpusError>())
                .is_some_and(lingrep_corpus::CorpusError::is_artifact_corruption) =>
        {
            Err(ExportScanError::CacheCorruption)
        }
        Err(other) => Err(ExportScanError::Sink(format!("{other}"))),
    }
}

/// Runs the export scan to completion, owning `cancel`. Recompiles the accepted
/// source, projects KWIC inline through [`ExportSink`], and classifies the
/// outcome. Only `Completed` yields data.
#[cfg(test)]
fn run_export_scan(
    source: &str,
    artifact: &lingrep_corpus::CorpusArtifact,
    pool: &Arc<rayon::ThreadPool>,
    cancel: &CancellationFlag,
) -> Result<ExportScanData, ExportScanError> {
    run_export_scan_with_compounds(
        source,
        artifact,
        pool,
        cancel,
        RunOptions::default(),
        Default::default(),
        export_rows_per_pattern(1),
    )
    .map(|(data, _omissions)| data)
}

fn run_export_scan_with_compounds(
    source: &str,
    artifact: &lingrep_corpus::CorpusArtifact,
    pool: &Arc<rayon::ThreadPool>,
    cancel: &CancellationFlag,
    options: RunOptions,
    scope: crate::search_scope::BoundScope,
    rows_per_pattern: usize,
) -> Result<(ExportScanData, Option<OversizedSentenceOmissions>), ExportScanError> {
    let mut output = compile_web_pattern(source)
        .map_err(|error| ExportScanError::Compile(format!("{error}")))?;
    output.matcher = output.matcher.with_overlaps(options.overlaps);
    // Seeded from PUBLISHED names, not from `patterns()`. A record relabeled by
    // `output_name` carries a name `patterns()` does not contain, and this sink
    // rejects an unknown name with a hard execution error — so seeding the
    // other way would fail the whole run for any catalog declaring a rename.
    let policy = output.matcher.catalog_policy();
    let names: Vec<String> = policy
        .published_names(output.matcher.patterns().keys().map(CompactString::as_str))
        .into_iter()
        .map(str::to_owned)
        .collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut sink = ExportSink::new_with_compounds(
        &name_refs,
        MAX_EXPORT_ROWS,
        rows_per_pattern,
        EXPORT_KWIC_CHAR_CAP,
        options.compounds,
    );
    let bound_scan =
        BoundScan::prepare(&output.matcher, artifact, pool, scope, cancel).map_err(|error| {
            match error {
                ScanSetupError::Schema(error) | ScanSetupError::Source(error) => {
                    if error.is_artifact_corruption() {
                        ExportScanError::CacheCorruption
                    } else {
                        ExportScanError::Sink(error.to_string())
                    }
                }
                ScanSetupError::Bind(error) => ExportScanError::Bind(format!("{error}")),
            }
        })?;
    let mut progress = |_, _: &ExportSink| {};
    let (outcome, omissions) = bound_scan.execute(
        pool,
        cancel,
        lingrep_core::execution::PolicySelection::Apply.into(),
        &mut sink,
        &mut progress,
    );
    let data = classify_outcome(outcome, sink)?;
    Ok((data, omissions))
}

/// Cancel the scan's flag if the request future is dropped (client disconnect),
/// unless disarmed after a successful await.
pub(super) struct CancelOnDrop {
    pub(super) flag: CancellationFlag,
    pub(super) armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.flag.cancel();
        }
    }
}

fn rejection(
    status: StatusCode,
    locale: WorkbookLocale,
    english: &'static str,
    japanese: &'static str,
) -> Response {
    let (lang, message) = match locale {
        WorkbookLocale::English => ("en", english),
        WorkbookLocale::Japanese => ("ja", japanese),
    };
    (
        status,
        Html(format!(
            "<div class=\"alert alert-error\" lang=\"{lang}\">{message}</div>"
        )),
    )
        .into_response()
}

fn results_gone(locale: WorkbookLocale) -> Response {
    rejection(
        StatusCode::NOT_FOUND,
        locale,
        "The server no longer holds these results. Search again, then download them.",
        "この結果はサーバーに残っていません。もう一度検索してから、ダウンロードしてください。",
    )
}

fn corpus_unavailable(locale: WorkbookLocale) -> Response {
    rejection(
        StatusCode::CONFLICT,
        locale,
        "The corpus was rebuilt or became unavailable after these results were produced. Run \
         the search again, then download the results.",
        "この結果を出したあとで、コーパスが再構築されたか、利用できなくなりました。もう一度検索してから、ダウンロードしてください。",
    )
}

fn export_failed(locale: WorkbookLocale) -> Response {
    rejection(
        StatusCode::INTERNAL_SERVER_ERROR,
        locale,
        "The server could not build the download. Search again, then download the \
         results. The server log records the cause.",
        "ダウンロードするファイルを作成できませんでした。もう一度検索してから、ダウンロードしてください。原因はサーバーのログに記録されています。",
    )
}

fn corpus_unreadable(locale: WorkbookLocale) -> Response {
    rejection(
        StatusCode::INTERNAL_SERVER_ERROR,
        locale,
        "The corpus data could not be read.",
        "コーパスデータを読み込めませんでした。",
    )
}

fn lookup_rejection(error: SnapshotLookupError, locale: WorkbookLocale) -> Response {
    match error {
        SnapshotLookupError::UnknownWorkbench => results_gone(locale),
        SnapshotLookupError::StaleSnapshot => rejection(
            StatusCode::CONFLICT,
            locale,
            "A newer run replaced these results. Download the results the page shows.",
            "この結果は新しい検索の結果に置き換わりました。元のページに表示されている結果をダウンロードしてください。",
        ),
    }
}

#[derive(Default, serde::Deserialize)]
struct ExportOptions {
    #[serde(default)]
    locale: WorkbookLocale,
}

async fn export(
    State(store): State<RequestStore>,
    Path((workbench_id, revision)): Path<(String, u64)>,
    Query(options): Query<ExportOptions>,
) -> Response {
    let workbench = WorkbenchId::new(&workbench_id);
    let revision_id = RevisionId(revision);

    // Fast-fail before queueing for the permit.
    if let Err(error) = store
        .coordinators
        .displayed_snapshot(&workbench, revision_id)
        .await
    {
        return lookup_rejection(error, options.locale);
    }

    // Serialise with display scans; the permit is MOVED into the blocking task
    // below so it releases when the scan actually ends.
    let permit = store.coordinators.acquire_scan_permit().await;

    // Re-validate: a preceding scan may have made the wait long.
    let snapshot = match store
        .coordinators
        .displayed_snapshot(&workbench, revision_id)
        .await
    {
        Ok(snapshot) => snapshot,
        Err(error) => return lookup_rejection(error, options.locale),
    };
    // The workbench's own corpus, not the store's default: the identity check
    // below is only meaningful against the corpus the snapshot was scanned from.
    // The key comes back with the runtime because the About sheet must NAME this
    // same corpus further down, and one binding should cost one lookup.
    let Some((corpus_key, runtime)) = store.coordinators.bound_entry(&workbench).await else {
        return results_gone(options.locale);
    };
    let Some(ready) = runtime.ready().await else {
        return corpus_unavailable(options.locale);
    };
    if ready.identity != snapshot.corpus_identity {
        return corpus_unavailable(options.locale);
    }

    let cancel = CancellationFlag::new();
    let mut guard = CancelOnDrop {
        flag: cancel.clone(),
        armed: true,
    };

    let source = Arc::clone(&snapshot.source);
    let run_options = snapshot.run_options;
    let rows_per_pattern = export_rows_per_pattern(snapshot.patterns.len());
    let artifact = Arc::clone(&ready.artifact);
    let pool = Arc::clone(&ready.pool);
    let scan_cancel = cancel.clone();
    let scope = match ready.provenance().await {
        Ok(view) => crate::search_scope::BoundScope::new(snapshot.admission.clone(), view),
        Err(error) => {
            tracing::warn!(%error, "provenance view unavailable");
            return corpus_unreadable(options.locale);
        }
    };
    let scan = tokio::task::spawn_blocking(move || {
        let _permit = permit; // released when the scan ends, not when the future drops
        run_export_scan_with_compounds(
            &source,
            &artifact,
            &pool,
            &scan_cancel,
            run_options,
            scope,
            rows_per_pattern,
        )
    })
    .await;
    guard.armed = false; // await returned; disarm the cancel-on-drop guard

    let (data, omissions) = match scan {
        Ok(Ok(scanned)) => scanned,
        Ok(Err(ExportScanError::CacheCorruption)) => {
            let message = super::corrupt_artifact_message(&runtime, &ready).await;
            return rejection(
                StatusCode::INTERNAL_SERVER_ERROR,
                options.locale,
                message.english,
                message.japanese,
            );
        }
        Ok(Err(ExportScanError::Cancelled)) => {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        Ok(Err(ExportScanError::Compile(message))) => {
            tracing::warn!(%message, "export recompile failed");
            return export_failed(options.locale);
        }
        Ok(Err(ExportScanError::Bind(message))) => {
            tracing::warn!(%message, "export catalog did not bind to the corpus schema");
            return export_failed(options.locale);
        }
        Ok(Err(ExportScanError::Sink(message))) => {
            tracing::warn!(%message, "export sink failed");
            return export_failed(options.locale);
        }
        Err(_) => return export_failed(options.locale),
    };
    let provenance = BoundProvenance::open(&ready).await.ok();

    // Section labels via CHUNKED provenance reads.
    let mut ids: Vec<u64> = data
        .patterns
        .iter()
        .flat_map(|pattern| pattern.rows.iter().map(|row| row.sentence_index))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let mut sections: HashMap<u64, String> = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(PROVENANCE_CHUNK) {
        let sentence_ids: Vec<SentenceId> = chunk.iter().map(|&id| SentenceId::new(id)).collect();
        let page = read_provenance(provenance.as_ref(), &sentence_ids).await;
        for (id, entry) in chunk.iter().zip(page) {
            let joined = entry
                .map_or_default(|provenance| section_labels(&provenance.active_regions).join(", "));
            sections.insert(*id, joined);
        }
    }

    // The workbench's own corpus. A runtime carries no researcher-facing name,
    // so the bound KEY resolves the slot that does; the path never leaves the
    // server. A slot that vanished since admission falls back to the generic
    // label rather than naming some other corpus.
    let corpus_name = store
        .corpora
        .resolve(Some(corpus_key.as_str()))
        .map_or_else(
            || crate::corpus_context::UNNAMED_CORPUS.to_owned(),
            |slot| slot.display_name.clone(),
        );
    let about = AboutMeta {
        locale: options.locale,
        scan_scope: match (snapshot.search_scope.is_unrestricted(), &omissions) {
            (true, None) => "complete unfiltered corpus",
            (true, Some(_)) => "unfiltered corpus except the skipped sentences",
            (false, None) => "accepted search scope",
            (false, Some(_)) => "accepted search scope except the skipped sentences",
        }
        .into(),
        skipped_sentences: options.locale.omission_notice(omissions.as_ref()),
        filters: serde_json::to_string(&snapshot.search_scope).unwrap_or_default(),
        overlaps: crate::snapshot::overlaps_value(snapshot.run_options.overlaps)
            .unwrap_or("catalog"),
        corpus: corpus_name,
        corpus_id: identity_digest(&snapshot.corpus_identity),
        dictionary: store
            .config
            .dict_path
            .as_deref()
            .map_or_else(String::new, corpus_display_name),
        revision,
        exact_matches: data.exact_matches,
        exported_rows: data.exported_rows as u64,
        pattern_source: snapshot.source.to_string(),
    };
    let exported_at = jiff::Timestamp::now()
        .display_with_offset(jiff::tz::Offset::UTC)
        .to_string();

    let bytes = match tokio::task::spawn_blocking(move || {
        build_workbook(&about, &data.patterns, &sections, &exported_at)
    })
    .await
    {
        Ok(Ok(bytes)) => bytes,
        _ => return export_failed(options.locale),
    };

    let filename = format!("concordance-{revision}.xlsx");
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
                    .expect("ascii filename is a valid header value"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        bytes,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::sink::ExportSink;
    use lingrep_core::execution::{ExecutionError, RunOutcome};
    use lingrep_core::execution::{ExecutionLimits, PolicySelection, SentenceAdmission};
    use lingrep_core::testing::execution::execute_fixture;

    #[test]
    fn each_pattern_may_fill_an_equal_share_of_the_export() {
        assert_eq!(export_rows_per_pattern(1), MAX_EXPORT_ROWS);
        assert_eq!(export_rows_per_pattern(4), MAX_EXPORT_ROWS / 4);
        assert_eq!(export_rows_per_pattern(0), MAX_EXPORT_ROWS);
        assert_eq!(
            export_rows_per_pattern(MAX_EXPORT_ROWS),
            MIN_EXPORT_ROWS_PER_PATTERN
        );
    }

    #[test]
    fn export_attributes_add_orth_beside_kwic_demand() {
        use lingrep_core::token_match::{AttributeKey, TokenAttributeIndex, TokenSchema};

        let matcher = crate::patterns::compile_web_pattern(
            "transform: [{op: \"truncate_before\", stop: \"[upos=SCONJ]\"}]\n\
             pattern p := ^ []+ $.",
        )
        .unwrap()
        .matcher;

        let schema = TokenSchema::unidic_morphology();
        let projected = crate::coordinator::scan_projection_attributes(&matcher, &schema);
        assert!(projected.contains(&AttributeKey::from(TokenAttributeIndex::Pos)));
        assert!(projected.contains(&AttributeKey::from(TokenAttributeIndex::Orth)));
        assert!(projected.contains(&AttributeKey::from(TokenAttributeIndex::Surface)));
    }

    fn scan_full_export_for_test(
        ready: &crate::corpus_runtime::ReadyCorpus,
        source: &str,
    ) -> ExportScanData {
        let output = crate::patterns::compile_web_pattern(source).unwrap();
        let policy = output.matcher.catalog_policy();
        let names: Vec<String> = policy
            .published_names(output.matcher.patterns().keys().map(CompactString::as_str))
            .into_iter()
            .map(str::to_owned)
            .collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut sink = ExportSink::new(
            &name_refs,
            MAX_EXPORT_ROWS,
            export_rows_per_pattern(name_refs.len()),
            EXPORT_KWIC_CHAR_CAP,
        );
        let schema = ready.artifact.token_schema().unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let execution_source = ready.artifact.bound_sentence_source(&projection).unwrap();
        let mut progress = |_, _: &ExportSink| {};
        let mut observer = |_: lingrep_core::execution::TokenizedBatchObservation| Ok(());
        let outcome = execute_fixture(
            execution_source,
            |_| {
                #[expect(
                    clippy::unreachable,
                    reason = "prepared fixture sentences are already tokenized"
                )]
                {
                    unreachable!("fixture is already tokenized")
                }
            },
            &output.matcher,
            &ready.pool,
            &ExecutionLimits::default(),
            1_024,
            &CancellationFlag::new(),
            &mut sink,
            &mut progress,
            &mut observer,
            PolicySelection::Apply,
            &SentenceAdmission::All,
        );
        classify_outcome(outcome, sink).expect("fixture export must complete")
    }

    #[test]
    fn export_projection_matches_full_source_when_policy_changes_the_span() {
        use lingrep_core::token_match::TokenInfo;

        let tokens = vec![
            TokenInfo::default().with_orth("前").with_pos("NOUN"),
            TokenInfo::default().with_orth("ので").with_pos("SCONJ"),
            TokenInfo::default().with_orth("後").with_pos("NOUN"),
        ];
        let (_dir, ready) = crate::corpus_runtime::test_ready_corpus(vec![tokens]);
        let source = "transform: [{op: \"truncate_before\", stop: \"[upos=SCONJ]\"}]\n\
                      pattern p := ^ []+ $.";

        let projected = run_export_scan(
            source,
            &ready.artifact,
            &ready.pool,
            &CancellationFlag::new(),
        )
        .expect("projected production export must complete");
        let full = scan_full_export_for_test(&ready, source);

        assert_eq!(projected.exact_matches, full.exact_matches);
        assert_eq!(projected.exported_rows, full.exported_rows);
        assert_eq!(projected.patterns.len(), full.patterns.len());
        for (projected_pattern, full_pattern) in projected.patterns.iter().zip(&full.patterns) {
            assert_eq!(projected_pattern.name, full_pattern.name);
            assert_eq!(projected_pattern.exact_matches, full_pattern.exact_matches);
            assert_eq!(projected_pattern.rows.len(), full_pattern.rows.len());
            for (projected_row, full_row) in projected_pattern.rows.iter().zip(&full_pattern.rows) {
                assert_eq!(projected_row.sentence_index, full_row.sentence_index);
                assert_eq!(projected_row.left, full_row.left);
                assert_eq!(projected_row.key, full_row.key);
                assert_eq!(projected_row.right, full_row.right);
            }
        }
        let row = &projected.patterns[0].rows[0];
        assert_eq!(
            (row.left.as_str(), row.key.as_str(), row.right.as_str()),
            ("", "前", "ので後")
        );
    }

    #[test]
    fn cancelled_outcome_never_yields_data() {
        use compact_str::CompactString;
        use lingrep_core::execution::MatchSink;
        use lingrep_core::fsm::Match;
        use lingrep_core::token_match::TokenInfo;

        let mut sink = ExportSink::new(&["p"], 10, 10, 1_024);
        sink.push(
            &lingrep_core::execution::SentenceLocation {
                lookaround_divisions: None,
                source_metadata: None,
                corpus_sentence_ordinal: 7,
                document_id: lingrep_core::corpus::DocumentId::new(0),
                document_ordinal: 0,
                document_sentence_ordinal: 7,
                source_name: "".into(),
            },
            &[TokenInfo::default().with_orth("a")],
            &[Match {
                pattern: CompactString::from("p"),
                start: 0,
                end: 1,
                captures: Box::default(),
                graph_bindings: Box::default(),
                interpretations: Box::default(),
                lexical: None,
            }],
        )
        .unwrap();
        assert!(matches!(
            classify_outcome(Ok(RunOutcome::Cancelled(Default::default())), sink),
            Err(ExportScanError::Cancelled)
        ));
    }

    #[test]
    fn only_confirmed_corruption_requests_recovery() {
        let make_sink = || ExportSink::new(&["p"], 10, 10, 1_024);
        let bad_component = lingrep_corpus::CorpusError::ComponentChecksumMismatch {
            component: "tokens.v1.zst",
        };
        let confirmed = std::io::Error::new(std::io::ErrorKind::InvalidData, bad_component);
        assert!(matches!(
            classify_outcome(Err(ExecutionError::Cache(confirmed)), make_sink()),
            Err(ExportScanError::CacheCorruption)
        ));
        for error in [
            ExecutionError::Source {
                ordinal: 0,
                message: "scan made no progress".into(),
            },
            ExecutionError::Cache(std::io::Error::other("cannot open cache")),
        ] {
            assert!(matches!(
                classify_outcome(Err(error), make_sink()),
                Err(ExportScanError::Sink(_))
            ));
        }
    }

    #[test]
    fn a_catalog_that_cannot_bind_is_not_reported_as_a_corrupt_artifact() {
        use lingrep_core::token_match::TokenInfo;

        let (_dir, ready) = crate::corpus_runtime::test_ready_corpus(vec![vec![
            TokenInfo::default().with_orth("食べる").with_pos("VERB"),
        ]]);

        let outcome = run_export_scan(
            "p := (?<v> [upos=VERB]) (?<n> []) where $v -[obj]-> $n.",
            &ready.artifact,
            &ready.pool,
            &CancellationFlag::new(),
        );

        assert!(matches!(outcome, Err(ExportScanError::Bind(_))));
    }

    #[test]
    fn completed_yields_data() {
        let sink = ExportSink::new(&["p"], 10, 10, 1_024);
        assert!(classify_outcome(Ok(RunOutcome::Completed(Default::default())), sink).is_ok());
    }

    #[tokio::test]
    async fn every_rejection_has_japanese_text_under_the_japanese_locale() {
        let rejections: [fn(WorkbookLocale) -> Response; 6] = [
            results_gone,
            corpus_unavailable,
            export_failed,
            corpus_unreadable,
            |locale| lookup_rejection(SnapshotLookupError::UnknownWorkbench, locale),
            |locale| lookup_rejection(SnapshotLookupError::StaleSnapshot, locale),
        ];
        for rejection in rejections {
            let body = axum::body::to_bytes(rejection(WorkbookLocale::Japanese).into_body(), 4_096)
                .await
                .unwrap();
            let body = String::from_utf8(body.to_vec()).unwrap();
            assert!(body.contains("lang=\"ja\""), "{body}");
            assert!(
                body.chars().any(|c| ('\u{3040}'..='\u{30ff}').contains(&c)),
                "{body}"
            );
        }
    }
}
