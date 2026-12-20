use std::sync::Arc;

use lingrep_core::fsm::policy_program::Overlaps;

pub use crate::snapshot::CompletedSnapshot;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkbenchId(String);

impl WorkbenchId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn random() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RevisionId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheReadinessView {
    Ready,
    Building,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptPhase {
    WaitingForCorpus,
    Queued,
    Running,
    Completed,
    Cancelled(CancelReason),
    Failed(AttemptFailure),
}

impl AttemptPhase {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled(_) | Self::Failed(_))
    }

    pub fn failure(&self) -> Option<&AttemptFailure> {
        match self {
            Self::Failed(failure) => Some(failure),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReason {
    User,
    Superseded,
    Shutdown,
    /// The workbench had no open event stream for the grace period.
    Abandoned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryAttempt {
    pub search_scope: crate::search_scope::SearchScope,
    pub revision: RevisionId,
    pub source: Arc<str>,
    pub phase: AttemptPhase,
    pub(crate) pattern: Option<String>,
    pub(crate) overlaps: Overlaps,
}

impl QueryAttempt {
    pub fn is_terminal(&self) -> bool {
        self.phase.is_terminal()
    }

    pub fn failure(&self) -> Option<&AttemptFailure> {
        self.phase.failure()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    Compile,
    /// The corpus remains usable with catalogs compatible with its token schema.
    Binding,
    /// The question specifies an analysis identity absent from the served corpus.
    AnalysisChanged,
    VectorsChanged,
    Scope,
    Cache,
    Execution,
    /// The results exceed the server's budget for retaining a run's results.
    ResultLimit,
    /// A completed scan whose result contradicts the corpus's own provenance
    /// (sentence-count mismatch) or a corrupt-cache decode failure. Distinct
    /// from a genuine matcher `Execution` error or a worker panic.
    Integrity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptFailure {
    pub category: ErrorCategory,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatorEvent {
    Completed {
        revision: RevisionId,
        snapshot: Arc<CompletedSnapshot>,
    },
    Cancelled {
        revision: RevisionId,
        reason: CancelReason,
    },
    Failed {
        revision: RevisionId,
        failure: AttemptFailure,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RevisionCoordinatorState {
    displayed_snapshot: Option<Arc<CompletedSnapshot>>,
    current_attempt: Option<QueryAttempt>,
}

impl RevisionCoordinatorState {
    pub fn displayed_snapshot(&self) -> Option<&CompletedSnapshot> {
        self.displayed_snapshot.as_deref()
    }

    pub(crate) fn displayed_snapshot_arc(&self) -> Option<&Arc<CompletedSnapshot>> {
        self.displayed_snapshot.as_ref()
    }

    pub fn current_attempt(&self) -> Option<&QueryAttempt> {
        self.current_attempt.as_ref()
    }

    pub fn is_terminal(&self) -> bool {
        self.current_attempt
            .as_ref()
            .is_some_and(QueryAttempt::is_terminal)
    }

    pub fn accept(
        &mut self,
        revision: RevisionId,
        source: Arc<str>,
        readiness: CacheReadinessView,
        search_scope: crate::search_scope::SearchScope,
    ) -> bool {
        self.accept_search(
            revision,
            source,
            readiness,
            search_scope,
            None,
            Overlaps::Catalog,
        )
    }

    pub(crate) fn accept_search(
        &mut self,
        revision: RevisionId,
        source: Arc<str>,
        readiness: CacheReadinessView,
        search_scope: crate::search_scope::SearchScope,
        pattern: Option<String>,
        overlaps: Overlaps,
    ) -> bool {
        if self
            .current_attempt
            .as_ref()
            .is_some_and(|attempt| revision <= attempt.revision)
        {
            return false;
        }
        self.current_attempt = Some(QueryAttempt {
            search_scope,
            revision,
            source,
            pattern,
            overlaps,
            phase: match readiness {
                CacheReadinessView::Ready => AttemptPhase::Queued,
                CacheReadinessView::Building | CacheReadinessView::Failed => {
                    AttemptPhase::WaitingForCorpus
                }
            },
        });
        true
    }

    pub fn mark_running(&mut self, revision: RevisionId) -> bool {
        let Some(attempt) = self.current_attempt.as_mut() else {
            return false;
        };
        if attempt.revision != revision || attempt.phase != AttemptPhase::Queued {
            return false;
        }
        attempt.phase = AttemptPhase::Running;
        true
    }

    pub fn mark_queued(&mut self, revision: RevisionId) -> bool {
        let Some(attempt) = self.current_attempt.as_mut() else {
            return false;
        };
        if attempt.revision != revision {
            return false;
        }
        match attempt.phase {
            AttemptPhase::WaitingForCorpus => {
                attempt.phase = AttemptPhase::Queued;
                true
            }
            AttemptPhase::Queued => true,
            _ => false,
        }
    }

    pub fn apply_terminal(&mut self, event: CoordinatorEvent) -> bool {
        let (revision, phase, completed_snapshot) = match event {
            CoordinatorEvent::Completed { revision, snapshot } => {
                if snapshot.revision != revision {
                    return false;
                }
                (revision, AttemptPhase::Completed, Some(snapshot))
            }
            CoordinatorEvent::Cancelled { revision, reason } => {
                (revision, AttemptPhase::Cancelled(reason), None)
            }
            CoordinatorEvent::Failed { revision, failure } => {
                (revision, AttemptPhase::Failed(failure), None)
            }
        };
        let Some(attempt) = self.current_attempt.as_mut() else {
            return false;
        };
        if attempt.revision != revision || attempt.is_terminal() {
            return false;
        }
        attempt.phase = phase;
        if let Some(snapshot) = completed_snapshot {
            self.displayed_snapshot = Some(snapshot);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_payload_is_carried_only_by_failed_phase() {
        let mut state = RevisionCoordinatorState::default();
        assert!(state.accept(
            RevisionId(1),
            "p := [upos=NOUN].".into(),
            CacheReadinessView::Ready,
            Default::default(),
        ));
        assert!(state.current_attempt().unwrap().failure().is_none());
        assert!(!state.is_terminal());

        let failure = AttemptFailure {
            category: ErrorCategory::Compile,
            message: "bad syntax".into(),
        };
        assert!(state.apply_terminal(CoordinatorEvent::Failed {
            revision: RevisionId(1),
            failure: failure.clone(),
        }));
        let attempt = state.current_attempt().unwrap();
        assert_eq!(attempt.phase, AttemptPhase::Failed(failure.clone()));
        assert_eq!(attempt.failure(), Some(&failure));
        assert!(state.is_terminal());
    }
}
