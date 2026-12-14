use askama::Template;
use axum::{
    Router,
    extract::{Path, State},
    response::sse::{Event, Sse},
    routing::get,
};
use futures::stream::{Stream, StreamExt};
use std::convert::Infallible;

use crate::coordinator::CoordinatorView;
use crate::pattern_catalog::{project_pattern_catalog, sentence_coverage};
use crate::revision::{AttemptPhase, CancelReason, WorkbenchId};
use crate::revision_status::{RevisionStatusKind, project_revision_status};
use crate::snapshot::CompletedSnapshot;
use crate::state::RequestStore;
use crate::templates::{
    LivePatternResultData, LiveResults, PatternResultData, ResultEventFragment, ResultsExplorer,
    RevisionStatusFragment, format_count,
};

pub fn routes() -> Router<RequestStore> {
    Router::new().route("/stream/{request_id}", get(stream))
}

type BoxedSseStream = Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>>;

use std::pin::Pin;

pub(crate) struct StreamFrame {
    pub name: &'static str,
    pub body: String,
}

/// Pure projection of one coordinator view to its SSE frame. Lifted verbatim
/// from the stream `map` closure so the closure only wires transport; the
/// event-name selection and body strings are the observable SSE contract.
pub(crate) fn render_stream_event(view: &CoordinatorView, request_id: &str) -> StreamFrame {
    let status = project_revision_status(Some(view));
    if let Some(AttemptPhase::Completed) =
        view.state.current_attempt().map(|attempt| &attempt.phase)
    {
        let explorer = render_completed_results(view.state.displayed_snapshot(), request_id);
        let scope_control = String::new();
        let announcement = RevisionStatusFragment {
            request_id,
            status: &status,
        }
        .render()
        .unwrap_or_else(|_| "<p role=\"status\">Run complete.</p>".into());
        StreamFrame {
            name: "result",
            body: result_event_body(&explorer, &scope_control, &announcement),
        }
    } else {
        let status_html = RevisionStatusFragment {
            request_id,
            status: &status,
        }
        .render()
        .unwrap_or_else(|_| "<p>Unable to render run status.</p>".into());
        let name = if status.kind == RevisionStatusKind::Error {
            "error"
        } else if status.terminal {
            "cancelled"
        } else {
            "progress"
        };
        let live_html = view
            .live_summary
            .as_ref()
            .zip(view.state.current_attempt())
            .filter(|(summary, attempt)| attempt.revision == summary.revision)
            .and_then(|(summary, attempt)| match attempt.phase {
                AttemptPhase::Running => render_live_results(summary, false),
                AttemptPhase::Cancelled(CancelReason::User) => render_live_results(summary, true),
                _ => None,
            });
        StreamFrame {
            name,
            body: progress_event_body(&status_html, live_html.as_deref()),
        }
    }
}

pub async fn stream(
    State(store): State<RequestStore>,
    Path(request_id): Path<String>,
) -> Sse<BoxedSseStream> {
    let workbench = WorkbenchId::new(&request_id);
    if let Some(rx) = store.coordinators.subscribe(&workbench).await {
        let stream_request_id = request_id.clone();
        let views = tokio_stream::wrappers::WatchStream::new(rx);
        let coordinator_stream = futures::stream::unfold(
            (views, stream_request_id, false),
            |(mut views, request_id, finished)| async move {
                if finished {
                    return None;
                }
                let view = views.next().await?;
                let terminal = view.state.is_terminal();
                let frame = render_stream_event(&view, &request_id);
                Some((
                    Ok(Event::default().event(frame.name).data(frame.body)),
                    (views, request_id, terminal),
                ))
            },
        )
        .chain(futures::stream::once(async { Ok(close_event()) }));
        return Sse::new(Box::pin(coordinator_stream));
    }

    Sse::new(Box::pin(futures::stream::iter([
        Ok(Event::default().event("error").data(
            r#"<div class="alert alert-error" data-i18n="status.request_not_found">Request not found. Search again.</div>"#,
        )),
        Ok(close_event()),
    ])))
}

fn close_event() -> Event {
    Event::default().event("close").data("done")
}

/// Assemble the completed-`result` SSE body: an out-of-band swap of the rendered
/// results explorer, a clear of the stale banner, and the status announcement.
/// The two `_html` inputs are already-rendered fragments and are emitted verbatim.
fn result_event_body(explorer: &str, scope_control: &str, announcement: &str) -> String {
    ResultEventFragment {
        explorer,
        scope_control,
        announcement,
    }
    .render()
    .unwrap_or_else(|_| {
        format!(
            "<div id=\"results\" hx-swap-oob=\"innerHTML\">{explorer}</div>\
             {scope_control}\
             <div id=\"live-results\" hx-swap-oob=\"innerHTML\"></div>\
             <div id=\"results-stale\" hx-swap-oob=\"innerHTML\"></div>\
             {announcement}"
        )
    })
}

fn render_live_results(summary: &crate::coordinator::LiveSummary, stopped: bool) -> Option<String> {
    let mut rows = summary
        .rows
        .iter()
        .map(|row| LivePatternResultData {
            pattern_name: &row.name,
            count: row.total,
            count_label: format_count(row.total),
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|row| std::cmp::Reverse(row.count));
    LiveResults {
        examples: &summary.examples,
        results: &rows,
        stopped,
    }
    .render()
    .ok()
}

fn progress_event_body(status: &str, live_results: Option<&str>) -> String {
    match live_results {
        Some(live_results) => format!(
            "{status}<div id=\"live-results\" hx-swap-oob=\"innerHTML\">{live_results}</div>"
        ),
        None => format!("{status}<div id=\"live-results\" hx-swap-oob=\"innerHTML\"></div>"),
    }
}

/// Render the completed results explorer for `snapshot` (or the empty explorer
/// when there is none). Pure: this is the projection half of the completed SSE
/// event, lifted out of the stream `map` closure so the closure only wires
/// transport. `displayed_snapshot()` is a pure getter, so the value is taken
/// once.
fn render_completed_results(snapshot: Option<&CompletedSnapshot>, workbench_id: &str) -> String {
    let projection = snapshot.map_or_default(|snapshot| {
        let catalog = project_pattern_catalog(&snapshot.patterns);
        let results = catalog
            .patterns
            .into_iter()
            .map(|pattern| PatternResultData {
                pattern_id: pattern.pattern_key,
                pattern_name: pattern.name,
                count: pattern.exact_total,
                count_label: format_count(pattern.exact_total),
                auto_load: pattern.auto_load,
                authored_index: pattern.authored_index,
                metadata_groups: pattern.groups,
                coincident: pattern.coincident,
            })
            .collect::<Vec<_>>();
        (
            results,
            catalog.grouping_fields,
            catalog.default_grouping_field,
        )
    });
    let (results, grouping_fields, default_grouping_field) = projection;
    let revision = snapshot.map_or(0, |snapshot| snapshot.revision.0);
    let section_analysis = snapshot.and_then(|snapshot| {
        crate::section_analysis::render(
            snapshot,
            workbench_id,
            None,
            crate::section_dendrogram::ClusterOptions::default(),
            &crate::section_contrast::ContrastSelection::default(),
        )
    });
    ResultsExplorer {
        policy_drops: snapshot.and_then(|snapshot| snapshot.policy_drops.as_ref()),
        definition_coverage: snapshot.and_then(|snapshot| snapshot.definition_coverage.as_ref()),
        search_scope: snapshot.map(|snapshot| &snapshot.search_scope),
        excluded_sentences: snapshot.map_or(0, |snapshot| snapshot.excluded_sentences),
        cli_arguments: snapshot.map_or("", |snapshot| snapshot.cli_arguments.as_str()),
        workbench_id,
        revision,
        has_results: results.iter().any(|result| result.count > 0),
        results: &results,
        grouping_fields: &grouping_fields,
        default_grouping_field: default_grouping_field.as_deref().unwrap_or(""),
        coverage: snapshot.and_then(sentence_coverage),
        section_analysis: section_analysis.as_ref(),
    }
    .render()
    .unwrap_or_else(|_| "<div class=\"error\">Unable to render results.</div>".into())
}

#[cfg(test)]
mod tests {
    use super::result_event_body;
    use crate::coordinator::CoordinatorView;
    use crate::revision::{
        AttemptFailure, CacheReadinessView, CoordinatorEvent, ErrorCategory,
        RevisionCoordinatorState, RevisionId,
    };
    use lingrep_core::execution::ExecutionProgress;
    use std::sync::Arc;

    #[test]
    fn completed_results_with_no_snapshot_renders_the_empty_explorer() {
        let html = super::render_completed_results(None, "wb");
        assert!(html.contains("No matches"), "{html}");
        assert!(!html.contains("hx-trigger=\"load, click\""), "{html}");
        assert!(!html.contains("data-catalog-coverage"), "{html}");
    }

    #[test]
    fn completed_results_state_how_many_scanned_sentences_carry_a_match() {
        use crate::corpus_runtime::CorpusIdentity;
        use crate::snapshot::{CompletedSnapshot, PatternDescriptor, PatternKey, PatternOrigin};
        let snapshot = CompletedSnapshot {
            policy_drops: None,
            definition_coverage: None,
            named_groups: Default::default(),
            search_scope: Default::default(),
            excluded_sentences: 0,
            admission: Default::default(),
            cli_arguments: String::new(),
            sections: crate::section_tally::SectionAvailability::Available(
                crate::section_tally::SectionTally::unlabelled(),
            ),
            observed_sentences: 6_570,
            matched_sentences: 3_516,
            documents: None,
            revision: RevisionId(1),
            corpus_identity: CorpusIdentity::new("fixture"),
            source: std::sync::Arc::from(""),
            run_options: Default::default(),
            patterns: vec![PatternDescriptor {
                key: PatternKey::new(0).unwrap(),
                name: "p".into(),
                exact_total: 4_689,
                metadata_conflicts: Box::default(),
                metadata: Box::default(),
                origin: PatternOrigin::Authored { chained_total: 0 },
            }]
            .into_boxed_slice(),
            match_refs: Box::default(),
            result_index: None,
            capture_catalog: Box::default(),
            oversized_omissions: None,
            unavailable_attributes: None,
            vectors_binding: None,
        };
        let html = super::render_completed_results(Some(&snapshot), "wb");
        assert!(
            html.contains(
                r#"data-catalog-coverage data-i18n="results.coverage" data-i18n-args='{"matched": "3,516", "scanned": "6,570", "pct": "53.5"}'"#
            ),
            "{html}"
        );
        assert!(html.contains("3,516 of 6,570 scanned sentences"), "{html}");
    }

    #[test]
    fn result_event_body_pins_the_oob_swap_wrapper() {
        // The `explorer`/`announcement` inputs are pre-rendered fragments and are
        // emitted verbatim (angle brackets included) — this is the observable SSE
        // `result` payload, so it is pinned to the byte.
        let body = result_event_body("<EXPLORER/>", "<SCOPE/>", "<ANNOUNCE/>");
        assert_eq!(
            body,
            concat!(
                "<div id=\"results\" hx-swap-oob=\"innerHTML\"><EXPLORER/></div>",
                "<SCOPE/>",
                "<div id=\"live-results\" hx-swap-oob=\"innerHTML\"></div>",
                "<div id=\"results-stale\" hx-swap-oob=\"innerHTML\"></div>",
                "<ANNOUNCE/>",
            )
        );
    }

    fn running_view(sentences: u64, tokens: u64) -> CoordinatorView {
        running_view_in_scope(sentences, tokens, Default::default())
    }

    fn running_view_in_scope(
        sentences: u64,
        tokens: u64,
        scope: crate::search_scope::SearchScope,
    ) -> CoordinatorView {
        let mut state = RevisionCoordinatorState::default();
        assert!(state.accept(
            RevisionId(1),
            "p := [upos=NOUN].".into(),
            CacheReadinessView::Ready,
            scope
        ));
        assert!(state.mark_running(RevisionId(1)));
        CoordinatorView {
            state,
            progress: ExecutionProgress {
                sentences_admitted: sentences,
                sentences_matched: sentences,
                tokens_scanned: tokens,
                matches_found: 0,
                records_emitted: 0,
            },
            live_summary: None,
        }
    }

    #[test]
    fn progress_frame_supplies_a_bar_count_only_for_whole_corpus_searches() {
        use crate::search_scope::SearchScope;

        for (scope, unrestricted) in [
            (SearchScope::WholeCorpus, true),
            (SearchScope::filter(None, false, None), false),
            (SearchScope::Document(0), false),
        ] {
            let view = running_view_in_scope(3, 7, scope);
            let frame = super::render_stream_event(&view, "wb");
            assert_eq!(
                frame.body.contains(r#"data-sentences-scanned="3""#),
                unrestricted
            );
        }
    }

    #[test]
    fn running_phase_renders_a_progress_event() {
        let frame = super::render_stream_event(&running_view(3, 7), "wb");
        assert_eq!(frame.name, "progress");
        assert!(
            frame.body.contains("3 sentences, 7 tokens"),
            "{}",
            frame.body
        );
    }

    #[test]
    fn running_phase_publishes_exact_prefix_totals_in_a_separate_panel() {
        let mut view = running_view(3, 7);
        view.live_summary = Some(crate::coordinator::LiveSummary {
            corpus_identity: crate::corpus_runtime::CorpusIdentity::new("fixture"),
            preview: std::sync::Arc::from([]),
            examples: Arc::new(vec![crate::coordinator::LiveExample {
                dependency: None,
                pattern: "noun".into(),
                left: "前".into(),
                hit: "<猫>".into(),
                right: "後".into(),
            }]),
            capture_catalog: std::sync::Arc::from([]),
            publication_attributes: std::sync::Arc::from([]),
            revision: RevisionId(1),
            rows: vec![
                crate::coordinator::LivePatternTotal {
                    name: Arc::from("lower frequency"),
                    total: 2,
                },
                crate::coordinator::LivePatternTotal {
                    name: Arc::from("noun <unsafe>"),
                    total: 12_345,
                },
                crate::coordinator::LivePatternTotal {
                    name: Arc::from("equal frequency"),
                    total: 2,
                },
                crate::coordinator::LivePatternTotal {
                    name: Arc::from("zero matches"),
                    total: 0,
                },
            ]
            .into(),
        });

        let frame = super::render_stream_event(&view, "wb");

        assert_eq!(frame.name, "progress");
        assert!(frame.body.contains("id=\"live-results\""), "{}", frame.body);
        assert!(frame.body.contains("前<mark>&#60;猫&#62;</mark>後"));
        assert!(frame.body.contains("12,345"), "{}", frame.body);
        assert!(
            frame.body.contains("noun &#60;unsafe&#62;"),
            "{}",
            frame.body
        );
        assert!(!frame.body.contains("noun <unsafe>"), "{}", frame.body);
        let positions = [
            "noun &#60;unsafe&#62;",
            "lower frequency",
            "equal frequency",
            "zero matches",
        ]
        .map(|name| frame.body.find(name).expect("live pattern row"));
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn a_live_summary_from_another_revision_is_not_rendered() {
        let mut view = running_view(3, 7);
        view.live_summary = Some(crate::coordinator::LiveSummary {
            corpus_identity: crate::corpus_runtime::CorpusIdentity::new("fixture"),
            preview: std::sync::Arc::from([]),
            examples: Default::default(),
            capture_catalog: std::sync::Arc::from([]),
            publication_attributes: std::sync::Arc::from([]),
            revision: RevisionId(2),
            rows: vec![crate::coordinator::LivePatternTotal {
                name: Arc::from("stale"),
                total: 99,
            }]
            .into(),
        });

        let frame = super::render_stream_event(&view, "wb");

        assert!(!frame.body.contains("stale"), "{}", frame.body);
        assert!(
            frame
                .body
                .contains("id=\"live-results\" hx-swap-oob=\"innerHTML\"></div>")
        );
    }

    #[test]
    fn a_search_the_reader_stopped_keeps_its_partial_totals() {
        let mut view = running_view(3, 7);
        view.live_summary = Some(crate::coordinator::LiveSummary {
            corpus_identity: crate::corpus_runtime::CorpusIdentity::new("fixture"),
            preview: std::sync::Arc::from([]),
            examples: Default::default(),
            capture_catalog: std::sync::Arc::from([]),
            publication_attributes: std::sync::Arc::from([]),
            revision: RevisionId(1),
            rows: vec![crate::coordinator::LivePatternTotal {
                name: Arc::from("verb"),
                total: 41,
            }]
            .into(),
        });
        assert!(view.state.apply_terminal(CoordinatorEvent::Cancelled {
            revision: RevisionId(1),
            reason: crate::revision::CancelReason::User,
        }));

        let frame = super::render_stream_event(&view, "wb");

        assert_eq!(frame.name, "cancelled");
        assert!(
            frame.body.contains("Matches before the run was stopped"),
            "{}",
            frame.body
        );
        assert!(frame.body.contains(">41<"), "{}", frame.body);
        assert!(!frame.body.contains("data-live-running"), "{}", frame.body);
    }

    #[test]
    fn failed_phase_renders_an_error_event_with_the_failure_message() {
        let mut state = RevisionCoordinatorState::default();
        assert!(state.accept(
            RevisionId(1),
            "p := [upos=NOUN].".into(),
            CacheReadinessView::Ready,
            Default::default()
        ));
        assert!(state.apply_terminal(CoordinatorEvent::Failed {
            revision: RevisionId(1),
            failure: AttemptFailure {
                category: ErrorCategory::Execution,
                message: "The corpus scan could not be completed.".into(),
            },
        }));
        let view = CoordinatorView {
            state,
            progress: ExecutionProgress::default(),
            live_summary: None,
        };
        let frame = super::render_stream_event(&view, "wb");
        assert_eq!(frame.name, "error");
        assert!(
            frame
                .body
                .contains("The corpus scan could not be completed."),
            "{}",
            frame.body
        );
        assert!(
            frame
                .body
                .contains("id=\"live-results\" hx-swap-oob=\"innerHTML\"></div>")
        );
    }

    #[test]
    fn completed_phase_renders_a_result_event_with_the_oob_wrapper() {
        use crate::corpus_runtime::CorpusIdentity;
        use crate::snapshot::{CompletedSnapshot, PatternDescriptor, PatternKey, PatternOrigin};
        let mut state = RevisionCoordinatorState::default();
        assert!(state.accept(
            RevisionId(1),
            "p := [upos=NOUN].".into(),
            CacheReadinessView::Ready,
            Default::default()
        ));
        let snapshot = Arc::new(CompletedSnapshot {
            policy_drops: None,
            definition_coverage: None,
            named_groups: Default::default(),
            search_scope: Default::default(),
            excluded_sentences: 0,
            admission: Default::default(),
            cli_arguments: String::new(),
            sections: crate::section_tally::SectionAvailability::Available(
                crate::section_tally::SectionTally::unlabelled(),
            ),
            observed_sentences: 0,
            matched_sentences: 0,
            documents: None,
            revision: RevisionId(1),
            corpus_identity: CorpusIdentity::new("fixture"),
            source: std::sync::Arc::from(""),
            run_options: Default::default(),
            patterns: vec![PatternDescriptor {
                key: PatternKey::new(0).unwrap(),
                name: "p".into(),
                exact_total: 0,
                metadata_conflicts: Box::default(),
                metadata: Box::default(),
                origin: PatternOrigin::Authored { chained_total: 0 },
            }]
            .into_boxed_slice(),
            match_refs: Box::default(),
            result_index: None,
            capture_catalog: Box::default(),
            oversized_omissions: None,
            unavailable_attributes: None,
            vectors_binding: None,
        });
        assert!(state.apply_terminal(CoordinatorEvent::Completed {
            revision: RevisionId(1),
            snapshot,
        }));
        let view = CoordinatorView {
            state,
            progress: ExecutionProgress::default(),
            live_summary: None,
        };
        let frame = super::render_stream_event(&view, "wb");
        assert_eq!(frame.name, "result");
        assert!(
            frame
                .body
                .contains("id=\"results\" hx-swap-oob=\"innerHTML\""),
            "{}",
            frame.body
        );
        assert!(
            frame
                .body
                .contains("id=\"live-results\" hx-swap-oob=\"innerHTML\"></div>")
        );
    }
    #[test]
    fn cancelled_revisions_render_a_terminal_event() {
        for reason in [
            crate::revision::CancelReason::Abandoned,
            crate::revision::CancelReason::Superseded,
        ] {
            let mut view = running_view(3, 7);
            assert!(view.state.apply_terminal(CoordinatorEvent::Cancelled {
                revision: RevisionId(1),
                reason,
            }));
            let frame = super::render_stream_event(&view, "wb");
            assert_eq!(frame.name, "cancelled");
        }
    }

    #[tokio::test]
    async fn missing_requests_emit_a_close_event() {
        use axum::{
            extract::{Path, State},
            response::IntoResponse,
        };
        use http_body_util::BodyExt;
        let response = super::stream(
            State(crate::state::RequestStore::default()),
            Path("missing".into()),
        )
        .await
        .into_response();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body = std::str::from_utf8(&bytes).unwrap();
        assert!(body.contains("Request not found"), "{body}");
        assert!(body.contains("event: close\ndata: done\n\n"), "{body}");
    }
}
