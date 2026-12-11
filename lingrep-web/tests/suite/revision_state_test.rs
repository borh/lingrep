use std::sync::Arc;

use lingrep_web::corpus_runtime::CorpusIdentity;
use lingrep_web::revision::{
    AttemptFailure, AttemptPhase, CacheReadinessView, CancelReason, CoordinatorEvent,
    ErrorCategory, RevisionCoordinatorState, RevisionId,
};
use lingrep_web::snapshot::CompletedSnapshot;

fn snapshot(revision: u64) -> Arc<CompletedSnapshot> {
    Arc::new(CompletedSnapshot {
        policy_drops: None,
        definition_coverage: None,
        named_groups: Default::default(),
        search_scope: Default::default(),
        excluded_sentences: 0,
        admission: Default::default(),
        cli_arguments: String::new(),
        sections: lingrep_web::section_tally::SectionAvailability::Available(
            lingrep_web::section_tally::SectionTally::unlabelled(),
        ),
        observed_sentences: 0,
        matched_sentences: 0,
        documents: None,
        revision: RevisionId(revision),
        corpus_identity: CorpusIdentity::new("corpus"),
        source: std::sync::Arc::from(""),
        run_options: Default::default(),
        patterns: Box::default(),
        match_refs: Box::default(),
        result_index: None,
        capture_catalog: Box::default(),
        oversized_omissions: None,
        unavailable_attributes: None,
        vectors_binding: None,
    })
}

#[test]
fn late_completion_after_cancellation_cannot_publish() {
    let mut state = RevisionCoordinatorState::default();
    state.accept(
        RevisionId(1),
        "one".into(),
        CacheReadinessView::Ready,
        Default::default(),
    );
    state.apply_terminal(CoordinatorEvent::Completed {
        revision: RevisionId(1),
        snapshot: snapshot(1),
    });
    state.accept(
        RevisionId(2),
        "two".into(),
        CacheReadinessView::Ready,
        Default::default(),
    );
    state.accept(
        RevisionId(3),
        "three".into(),
        CacheReadinessView::Ready,
        Default::default(),
    );
    state.apply_terminal(CoordinatorEvent::Completed {
        revision: RevisionId(2),
        snapshot: snapshot(2),
    });
    assert_eq!(state.displayed_snapshot().unwrap().revision, RevisionId(1));
}

#[test]
fn waiting_for_corpus_is_the_current_attempt() {
    let mut state = RevisionCoordinatorState::default();
    state.accept(
        RevisionId(1),
        "one".into(),
        CacheReadinessView::Building,
        Default::default(),
    );
    assert_eq!(
        state.current_attempt().unwrap().phase,
        AttemptPhase::WaitingForCorpus
    );
    state.accept(
        RevisionId(2),
        "two".into(),
        CacheReadinessView::Building,
        Default::default(),
    );
    assert_eq!(state.current_attempt().unwrap().revision, RevisionId(2));
}

#[test]
fn waiting_attempt_is_explicitly_promoted_before_running() {
    let mut state = RevisionCoordinatorState::default();
    state.accept(
        RevisionId(1),
        "one".into(),
        CacheReadinessView::Building,
        Default::default(),
    );

    assert!(state.mark_queued(RevisionId(1)));
    assert_eq!(state.current_attempt().unwrap().phase, AttemptPhase::Queued);
    assert!(state.mark_running(RevisionId(1)));
}

#[test]
fn a_duplicate_terminal_event_leaves_the_state_unchanged() {
    let mut state = RevisionCoordinatorState::default();
    state.accept(
        RevisionId(1),
        "one".into(),
        CacheReadinessView::Ready,
        Default::default(),
    );
    assert!(state.mark_running(RevisionId(1)));
    let completed = CoordinatorEvent::Completed {
        revision: RevisionId(1),
        snapshot: snapshot(1),
    };
    assert!(state.apply_terminal(completed.clone()));
    let once = state.clone();
    assert!(!state.apply_terminal(completed));
    assert_eq!(state, once);
}

#[test]
fn cloning_state_shares_the_source_allocation() {
    let mut state = RevisionCoordinatorState::default();
    assert!(state.accept(
        RevisionId(1),
        "p := [upos=NOUN].".into(),
        CacheReadinessView::Ready,
        Default::default()
    ));
    let cloned = state.clone();
    assert!(
        Arc::ptr_eq(
            &state.current_attempt().unwrap().source,
            &cloned.current_attempt().unwrap().source,
        ),
        "cloning the coordinator state must share the source allocation, not deep-copy it"
    );
}

#[hegel::test(test_cases = 300, derandomize = true)]
fn only_the_current_open_attempt_can_change_the_displayed_revision(tc: hegel::TestCase) {
    use hegel::generators::{integers, tuples, vecs};

    let operations = tc.draw(
        vecs(tuples!(
            integers::<u8>().max_value(4),
            integers::<u8>().max_value(2)
        ))
        .max_size(80),
    );
    let mut state = RevisionCoordinatorState::default();
    let mut attempt: Option<(RevisionId, AttemptPhase)> = None;
    let mut displayed = None;
    for (operation, target) in operations {
        let latest = attempt.as_ref().map_or(0, |(revision, _)| revision.0);
        let revision = RevisionId(match target {
            0 => latest.saturating_sub(1),
            1 => latest,
            _ => latest + 1,
        });
        if operation == 0 {
            let expected = attempt.is_none() || revision.0 > latest;
            assert_eq!(
                state.accept(
                    revision,
                    "source".into(),
                    CacheReadinessView::Ready,
                    Default::default()
                ),
                expected,
            );
            if expected {
                attempt = Some((revision, AttemptPhase::Queued));
            }
        } else {
            let (event, phase) = match operation {
                1 | 2 => (
                    CoordinatorEvent::Completed {
                        revision,
                        snapshot: snapshot(revision.0 + u64::from(operation == 2)),
                    },
                    AttemptPhase::Completed,
                ),
                3 => (
                    CoordinatorEvent::Cancelled {
                        revision,
                        reason: CancelReason::User,
                    },
                    AttemptPhase::Cancelled(CancelReason::User),
                ),
                _ => {
                    let failure = AttemptFailure {
                        category: ErrorCategory::Execution,
                        message: "failed run".into(),
                    };
                    (
                        CoordinatorEvent::Failed {
                            revision,
                            failure: failure.clone(),
                        },
                        AttemptPhase::Failed(failure),
                    )
                }
            };
            let expected = operation != 2 && attempt == Some((revision, AttemptPhase::Queued));
            assert_eq!(state.apply_terminal(event), expected);
            if expected {
                if operation == 1 {
                    displayed = Some(revision);
                }
                attempt = Some((revision, phase));
            }
        }
        assert_eq!(
            state
                .current_attempt()
                .map(|item| (item.revision, item.phase.clone())),
            attempt
        );
        assert_eq!(
            state.displayed_snapshot().map(|item| item.revision),
            displayed
        );
    }
}
