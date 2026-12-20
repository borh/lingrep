use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use lingrep_core::execution::{CancellationFlag, ExecutionProgress};
use lingrep_core::spill::{TempBudget, TempReservation};
use lingrep_core::token_match::AttributeKey;
use tokio::sync::{Mutex, Notify, Semaphore, watch};

use crate::corpus_runtime::{CacheReadiness, CorpusIdentity, CorpusRuntime, ReadyCorpus};
use crate::corpus_set::{CorpusName, CorpusSlot};
use crate::result_index::{DISK_BUDGET, ResultIndexError};
use crate::revision::{
    AttemptFailure, AttemptPhase, CacheReadinessView, CancelReason, CoordinatorEvent,
    ErrorCategory, RevisionCoordinatorState, RevisionId, WorkbenchId,
};
use crate::snapshot::{CompletedSnapshot, RunOptions};

mod reuse;
mod scan;

#[cfg(test)]
pub(crate) use scan::scan_projection_attributes;
pub(crate) use scan::{BoundScan, ScanSetupError};
use scan::{
    Prepared, ScanProgress, ScanTaskResult, cache_unavailable_failure, prepare_scan, resolve_scan,
    run_scan_blocking_with_options,
};

const ABANDONED_SCAN_GRACE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default)]
pub struct RevisionRequest {
    pub source: Arc<str>,
    /// Restricts the published results to this name after applying policy.
    pub pattern: Option<String>,
    pub index_results: bool,
    pub cache_namespace: Option<uuid::Uuid>,
    pub expected_analysis_identity: Option<String>,
    pub expected_vectors_blake3: Option<blake3::Hash>,
    /// Defaults to 1,000 lines and respects the server ceiling.
    pub retained: Option<usize>,
    pub run_options: RunOptions,
    pub search_scope: crate::search_scope::SearchScope,
}

/// Matches a revision's scan retains per pattern, clamped to the registry's
/// ceiling at admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Retained(usize);

impl Retained {
    pub(crate) fn within(asked: Option<usize>, ceiling: usize) -> Self {
        Self(asked.unwrap_or(1_000).clamp(1, ceiling))
    }

    pub(crate) fn get(self) -> usize {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotLookupError {
    #[error("workbench not found")]
    UnknownWorkbench,
    #[error("snapshot revision is no longer displayed")]
    StaleSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordinatorView {
    pub state: RevisionCoordinatorState,
    pub progress: ExecutionProgress,
    /// Provisional exact totals for the current revision's scanned prefix.
    ///
    /// Kept separate from the immutable completed snapshot:
    /// partial scans cannot back detail or export requests.
    pub live_summary: Option<LiveSummary>,
}

/// One pattern's cumulative total over the prefix scanned so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePatternTotal {
    pub name: Arc<str>,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveExample {
    pub dependency: Option<crate::graph_binding_view::DependencyView>,
    pub pattern: String,
    pub left: String,
    pub hit: String,
    pub right: String,
}

/// A revision-bound, provisional summary of the corpus prefix scanned so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSummary {
    pub revision: RevisionId,
    pub corpus_identity: CorpusIdentity,
    pub rows: Arc<[LivePatternTotal]>,
    pub examples: Arc<Vec<LiveExample>>,
    pub preview: Arc<[crate::result_index::ResultOccurrence]>,
    pub capture_catalog: Arc<[crate::snapshot::CaptureDescriptor]>,
    pub publication_attributes: Arc<[AttributeKey]>,
}

struct EntryState {
    coordinator: RevisionCoordinatorState,
    task: Option<RunningTask>,
}

struct RunningTask {
    cancel: CancellationFlag,
    handle: tokio::task::JoinHandle<()>,
}

impl RunningTask {
    fn stop(self) {
        self.cancel.cancel();
        self.handle.abort();
    }
}

impl EntryState {
    fn evictable(&self) -> bool {
        self.coordinator.is_terminal()
            && self
                .task
                .as_ref()
                .is_none_or(|task| task.handle.is_finished())
    }

    fn stop_task(&mut self) {
        if let Some(task) = self.task.take() {
            task.stop();
        }
    }
}

struct Entry {
    /// The corpus this workbench was admitted under. Fixed at admission — see
    /// `admit`'s `CorpusConflict` check — so a workbench's revisions can never
    /// straddle two corpora.
    corpus: CorpusName,
    runtime: Arc<CorpusRuntime>,
    /// The revision, its cancellation flag, and its task handle change under one lock.
    state: Mutex<EntryState>,
    view_tx: watch::Sender<CoordinatorView>,
    subscribed: Notify,
    last_touch: AtomicU64,
}

fn new_entry(slot: &CorpusSlot, touch: u64) -> Entry {
    let coordinator = RevisionCoordinatorState::default();
    let (view_tx, _) = watch::channel(CoordinatorView {
        state: coordinator.clone(),
        progress: ExecutionProgress::default(),
        live_summary: None,
    });
    Entry {
        corpus: slot.name.clone(),
        runtime: Arc::clone(&slot.runtime),
        state: Mutex::new(EntryState {
            coordinator,
            task: None,
        }),
        view_tx,
        subscribed: Notify::new(),
        last_touch: AtomicU64::new(touch),
    }
}

/// Document reads that may run at once, each bounded by the reading limits.
pub(crate) const READING_CONCURRENCY: usize = 2;
/// Pattern compilation / inspection tasks that may run at once.
const COMPILE_CONCURRENCY: usize = 2;

/// Bounded concurrency permits shared across live scans, document reads, and
/// pattern compilation tasks.
struct ConcurrencyBudgets {
    scan: Arc<Semaphore>,
    reading: Arc<Semaphore>,
    compiling: Arc<Semaphore>,
}

impl ConcurrencyBudgets {
    fn new(scan_concurrency: NonZeroUsize) -> Self {
        Self {
            scan: Arc::new(Semaphore::new(scan_concurrency.get())),
            reading: Arc::new(Semaphore::new(READING_CONCURRENCY)),
            compiling: Arc::new(Semaphore::new(COMPILE_CONCURRENCY)),
        }
    }

    #[cfg(test)]
    fn available_scan_permits(&self) -> usize {
        self.scan.available_permits()
    }

    fn try_acquire_scan_permit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        Arc::clone(&self.scan).try_acquire_owned().ok()
    }

    async fn acquire_scan_permit(&self) -> tokio::sync::OwnedSemaphorePermit {
        Arc::clone(&self.scan)
            .acquire_owned()
            .await
            .expect("scan permit semaphore is never closed")
    }

    async fn acquire_reading_permit(&self) -> tokio::sync::OwnedSemaphorePermit {
        Arc::clone(&self.reading)
            .acquire_owned()
            .await
            .expect("reading permit semaphore is never closed")
    }

    fn try_acquire_compile_permit(
        &self,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, PatternTaskError> {
        Arc::clone(&self.compiling)
            .try_acquire_owned()
            .map_err(|_| PatternTaskError::Busy)
    }
}

struct RegistryInner {
    entries: Mutex<HashMap<WorkbenchId, Arc<Entry>>>,
    budgets: ConcurrencyBudgets,
    index_budget: Arc<TempBudget>,
    cache: Option<Arc<reuse::Cache>>,
    max_refs: usize,
    max_entries: NonZeroUsize,
    tick: AtomicU64,
}

#[derive(Debug)]
pub(crate) struct IndexReservation {
    pub(crate) space: TempReservation,
    registry: Weak<RegistryInner>,
}

#[cfg(test)]
impl From<TempReservation> for IndexReservation {
    fn from(space: TempReservation) -> Self {
        Self {
            space,
            registry: Weak::new(),
        }
    }
}

impl IndexReservation {
    pub(crate) async fn grow_to(&mut self, needed: u64) {
        let held = self.space.held_bytes();
        if needed <= held {
            return;
        }
        let extra = needed - held;
        let growth = extra.max(held.min(DISK_BUDGET));
        while let Err(error) = self.space.try_grow(growth) {
            let remaining = error.budget().headroom_bytes();
            if remaining < extra
                && needed <= error.budget().limit_bytes()
                && let Some(inner) = self.registry.upgrade()
                && (CoordinatorRegistry { inner })
                    .reclaim_idle_index(extra)
                    .await
            {
                continue;
            }
            // SQLite may fit the batch even if the estimate included extra page splits.
            if remaining > 0 {
                let _ = self.space.try_grow(remaining);
            }
            break;
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum PatternTaskError {
    #[error("pattern workers are busy")]
    Busy,
    #[error("pattern worker failed: {0}")]
    Worker(tokio::task::JoinError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmitError {
    /// Every entry is active, subscribed, or unfinished, and the id is new.
    RegistryFull,
    /// The workbench exists and is bound to a different corpus. A workbench's
    /// corpus is fixed at admission, so honouring either corpus would let one
    /// workbench's revisions straddle two.
    CorpusConflict,
}

// `.unwrap()` in const position needs Rust 1.83+; this toolchain is Rust 2024.
const DEFAULT_MAX_ENTRIES: NonZeroUsize = NonZeroUsize::new(256).unwrap();
const INITIAL_INDEX_BYTES: u64 = 64 * 1024;
pub(crate) const DEFAULT_SCAN_CONCURRENCY: NonZeroUsize = NonZeroUsize::new(1).unwrap();

#[derive(Clone)]
pub struct CoordinatorRegistry {
    inner: Arc<RegistryInner>,
}

impl std::fmt::Debug for CoordinatorRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CoordinatorRegistry")
            .finish_non_exhaustive()
    }
}

impl CoordinatorRegistry {
    pub fn new(max_refs: usize) -> Self {
        Self::with_max_entries(max_refs, DEFAULT_MAX_ENTRIES)
    }

    pub fn with_max_entries(max_refs: usize, max_entries: NonZeroUsize) -> Self {
        Self::with_scan_concurrency(max_refs, max_entries, DEFAULT_SCAN_CONCURRENCY)
    }

    pub fn with_scan_concurrency(
        max_refs: usize,
        max_entries: NonZeroUsize,
        scan_concurrency: NonZeroUsize,
    ) -> Self {
        Self::with_limits(
            max_refs,
            max_entries,
            scan_concurrency,
            crate::result_index::SERVER_DISK_BUDGET,
        )
    }

    pub(crate) fn with_limits(
        max_refs: usize,
        max_entries: NonZeroUsize,
        scan_concurrency: NonZeroUsize,
        index_bytes: u64,
    ) -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                entries: Mutex::new(HashMap::new()),
                budgets: ConcurrencyBudgets::new(scan_concurrency),
                cache: None,
                index_budget: Arc::new(TempBudget::new(index_bytes)),
                max_refs,
                max_entries,
                tick: AtomicU64::new(0),
            }),
        }
    }

    #[cfg(test)]
    fn available_scan_permits(&self) -> usize {
        self.inner.budgets.available_scan_permits()
    }

    fn next_touch(&self) -> u64 {
        self.inner.tick.fetch_add(1, Ordering::Relaxed)
    }

    /// Test-only convenience over `admit`: same corpus-conflict enforcement,
    /// panicking instead of returning `Result` so callers that only care about
    /// getting an entry don't have to unwrap at every call site. Delegating
    /// (rather than reimplementing the insert) means a test that readmits a
    /// workbench under a different corpus panics here exactly as `admit` would,
    /// instead of silently keeping the first entry's corpus.
    #[cfg(test)]
    async fn entry(&self, workbench: &WorkbenchId, slot: &CorpusSlot) -> Arc<Entry> {
        self.admit(workbench, slot).await.expect(
            "test fixture admitted a workbench under a conflicting corpus or a full registry",
        )
    }

    /// Admit a coordinator entry for `workbench`, evicting the least-recently
    /// touched *evictable* entry (terminal, unsubscribed, and finished) when the
    /// registry is at capacity. An existing id under the same corpus is always
    /// readmitted (and touched); an existing id under a different corpus is
    /// rejected with `AdmitError::CorpusConflict` — a workbench's corpus is fixed
    /// at admission. A new id is rejected with `AdmitError::RegistryFull` when no
    /// entry is evictable.
    async fn admit(
        &self,
        workbench: &WorkbenchId,
        slot: &CorpusSlot,
    ) -> Result<Arc<Entry>, AdmitError> {
        let touch = self.next_touch();
        let mut entries = self.inner.entries.lock().await;
        if let Some(existing) = entries.get(workbench) {
            if existing.corpus != slot.name {
                return Err(AdmitError::CorpusConflict);
            }
            existing.last_touch.store(touch, Ordering::Relaxed);
            return Ok(Arc::clone(existing));
        }
        if entries.len() >= self.inner.max_entries.get() {
            // Least-recently-touched evictable entry: terminal + unsubscribed + finished.
            let mut victim: Option<(WorkbenchId, u64)> = None;
            for (id, entry) in entries.iter() {
                let unsubscribed = entry.view_tx.receiver_count() == 0;
                if unsubscribed && entry.state.lock().await.evictable() {
                    let last_touch = entry.last_touch.load(Ordering::Relaxed);
                    if victim.as_ref().is_none_or(|(_, best)| last_touch < *best) {
                        victim = Some((id.clone(), last_touch));
                    }
                }
            }
            match victim {
                Some((id, _)) => {
                    if let Some(entry) = entries.remove(&id) {
                        entry.state.lock().await.stop_task();
                    }
                }
                None => return Err(AdmitError::RegistryFull),
            }
        }
        let entry = Arc::new(new_entry(slot, touch));
        entries.insert(workbench.clone(), Arc::clone(&entry));
        Ok(entry)
    }

    pub async fn accept_revision(
        &self,
        workbench: WorkbenchId,
        slot: &CorpusSlot,
        request: RevisionRequest,
    ) -> Result<RevisionId, AdmitError> {
        let retained = Retained::within(request.retained, self.inner.max_refs);
        let entry = self.admit(&workbench, slot).await?;
        let readiness = entry.runtime.readiness().borrow().clone();
        let mut entry_state = entry.state.lock().await;
        let next = entry_state
            .coordinator
            .current_attempt()
            .map_or(1, |attempt| {
                attempt
                    .revision
                    .0
                    .checked_add(1)
                    .expect("revision id exhausted")
            });
        let revision = RevisionId(next);
        let search_scope = request.search_scope.clone();
        let accepted = entry.transition(
            &mut entry_state.coordinator,
            Some(ExecutionProgress::default()),
            |coordinator| {
                coordinator.accept_search(
                    revision,
                    Arc::clone(&request.source),
                    readiness_view(&readiness),
                    search_scope,
                    request.pattern.clone(),
                    request.run_options.overlaps,
                )
            },
        );
        assert!(accepted, "coordinator-allocated revision must be monotonic");

        let cancel = CancellationFlag::new();
        let registry = self.clone();
        let entry_for_task = Arc::clone(&entry);
        let task_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            registry
                .run_revision(entry_for_task, revision, request, retained, task_cancel)
                .await;
        });
        // Keep the task swap and stop under the lock so an older call cannot stop a newer task.
        if let Some(previous) = entry_state.task.replace(RunningTask { cancel, handle }) {
            previous.stop();
        }
        Ok(revision)
    }

    /// The corpus the workbench was admitted against — its key and its runtime
    /// — or `None` if the workbench is unknown.
    ///
    /// The single authoritative answer to "which corpus does this request
    /// concern". Handlers must not consult the corpus set directly for a
    /// workbench-scoped request: the workbench, not the URL, decides.
    ///
    /// Both halves come back together because the binding is one fact and one
    /// `entries` acquisition: a runtime is what a request *reads*, while only
    /// the key resolves the `CorpusSet` slot that can *name* the corpus to a
    /// researcher. A caller wanting just the runtime uses
    /// [`CoordinatorRegistry::bound_corpus`].
    pub async fn bound_entry(
        &self,
        workbench: &WorkbenchId,
    ) -> Option<(CorpusName, Arc<CorpusRuntime>)> {
        self.inner
            .entries
            .lock()
            .await
            .get(workbench)
            .map(|entry| (entry.corpus.clone(), Arc::clone(&entry.runtime)))
    }

    /// The runtime half of [`CoordinatorRegistry::bound_entry`], for the
    /// callers that only read from the corpus and never name it.
    pub async fn bound_corpus(&self, workbench: &WorkbenchId) -> Option<Arc<CorpusRuntime>> {
        self.bound_entry(workbench)
            .await
            .map(|(_name, runtime)| runtime)
    }

    pub async fn snapshot(&self, workbench: &WorkbenchId) -> Option<CoordinatorView> {
        let touch = self.next_touch();
        let entry = self.inner.entries.lock().await.get(workbench).cloned()?;
        entry.last_touch.store(touch, Ordering::Relaxed);
        let view = entry.view_tx.borrow().clone();
        Some(view)
    }

    pub async fn displayed_snapshot(
        &self,
        workbench: &WorkbenchId,
        expected: RevisionId,
    ) -> Result<Arc<CompletedSnapshot>, SnapshotLookupError> {
        let touch = self.next_touch();
        let entry = self
            .inner
            .entries
            .lock()
            .await
            .get(workbench)
            .cloned()
            .ok_or(SnapshotLookupError::UnknownWorkbench)?;
        entry.last_touch.store(touch, Ordering::Relaxed);
        let state = entry.state.lock().await;
        let snapshot = state
            .coordinator
            .displayed_snapshot_arc()
            .ok_or(SnapshotLookupError::StaleSnapshot)?;
        (snapshot.revision == expected)
            .then(|| Arc::clone(snapshot))
            .ok_or(SnapshotLookupError::StaleSnapshot)
    }

    /// At most two pattern tasks run per registry; cancelling a caller retains its slot until the task exits.
    pub(crate) async fn pattern_task<T: Send + 'static>(
        &self,
        task: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, PatternTaskError> {
        let permit = self.inner.budgets.try_acquire_compile_permit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            task()
        })
        .await
        .map_err(PatternTaskError::Worker)
    }

    /// Acquire the shared scan permit. The export path holds this INSIDE its
    /// blocking task so it is released when the scan actually ends — not when the
    /// request future drops — and so exports never oversubscribe the Rayon pool.
    pub(crate) fn try_acquire_scan_permit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.inner.budgets.try_acquire_scan_permit()
    }

    pub async fn acquire_scan_permit(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.inner.budgets.acquire_scan_permit().await
    }

    /// Acquire one of the permits for bounded document reads, which are
    /// separate from the scan permit.
    pub async fn acquire_reading_permit(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.inner.budgets.acquire_reading_permit().await
    }

    pub(crate) fn try_reserve_index_storage(&self) -> Option<IndexReservation> {
        let space = self
            .inner
            .index_budget
            .try_reserve(INITIAL_INDEX_BYTES)
            .ok()?;
        Some(IndexReservation {
            space,
            registry: Arc::downgrade(&self.inner),
        })
    }

    pub(crate) async fn reserve_index_storage(&self) -> Result<IndexReservation, ResultIndexError> {
        let space = self.reserve_index_bytes(INITIAL_INDEX_BYTES).await?;
        Ok(IndexReservation {
            space,
            registry: Arc::downgrade(&self.inner),
        })
    }

    pub(crate) async fn reserve_index_bytes(
        &self,
        bytes: u64,
    ) -> Result<TempReservation, ResultIndexError> {
        let budget = &self.inner.index_budget;
        if bytes > budget.snapshot().limit_bytes() {
            return Err(ResultIndexError::BudgetExceeded);
        }
        loop {
            if let Ok(space) = budget.try_reserve(bytes) {
                return Ok(space);
            }
            if !self.reclaim_idle_index(bytes).await {
                return Err(ResultIndexError::ServerBudgetExceeded);
            }
        }
    }

    async fn reclaim_idle_index(&self, requested: u64) -> bool {
        let mut entries = self.inner.entries.lock().await;
        if self.inner.index_budget.snapshot().headroom_bytes() >= requested {
            return true;
        }
        let mut victim = None;
        for (id, entry) in entries.iter() {
            if Arc::strong_count(entry) != 1 || entry.view_tx.receiver_count() != 0 {
                continue;
            }
            let state = entry.state.lock().await;
            if !state.evictable() {
                continue;
            }
            let Some(snapshot) = state.coordinator.displayed_snapshot_arc() else {
                continue;
            };
            // The coordinator and its watch value hold the baseline references.
            // A request can keep the snapshot or its index alive after eviction.
            if Arc::strong_count(snapshot) != 2
                || snapshot
                    .result_index
                    .as_ref()
                    .is_none_or(|index| Arc::strong_count(index) != 1)
            {
                continue;
            }
            let touch = entry.last_touch.load(Ordering::Relaxed);
            if victim.as_ref().is_none_or(|(_, oldest)| touch < *oldest) {
                victim = Some((id.clone(), touch));
            }
        }
        let Some((id, _)) = victim else {
            return false;
        };
        let entry = entries.remove(&id);
        drop(entries);
        drop(entry);
        true
    }

    pub async fn cancel(
        &self,
        workbench: &WorkbenchId,
        expected: RevisionId,
    ) -> Result<bool, SnapshotLookupError> {
        let entry = self
            .inner
            .entries
            .lock()
            .await
            .get(workbench)
            .cloned()
            .ok_or(SnapshotLookupError::UnknownWorkbench)?;
        let mut state = entry.state.lock().await;
        if state
            .coordinator
            .current_attempt()
            .is_none_or(|attempt| attempt.revision != expected)
            || state.coordinator.is_terminal()
        {
            return Ok(false);
        }
        let changed = entry.transition(&mut state.coordinator, None, |coordinator| {
            coordinator.apply_terminal(CoordinatorEvent::Cancelled {
                revision: expected,
                reason: CancelReason::User,
            })
        });
        if changed {
            state.stop_task();
        }
        Ok(changed)
    }

    pub async fn subscribe(
        &self,
        workbench: &WorkbenchId,
    ) -> Option<watch::Receiver<CoordinatorView>> {
        let touch = self.next_touch();
        self.inner.entries.lock().await.get(workbench).map(|entry| {
            entry.last_touch.store(touch, Ordering::Relaxed);
            let receiver = entry.view_tx.subscribe();
            entry.subscribed.notify_waiters();
            receiver
        })
    }

    async fn run_revision(
        &self,
        entry: Arc<Entry>,
        revision: RevisionId,
        request: RevisionRequest,
        retained: Retained,
        cancel: CancellationFlag,
    ) {
        let abandoned = entry.abandoned();
        tokio::pin!(abandoned);
        let admitted = async {
            let ready = self
                .wait_for_ready(&entry, &entry.runtime, revision)
                .await?;
            {
                let mut state = entry.state.lock().await;
                if !entry.transition(
                    &mut state.coordinator,
                    Some(ExecutionProgress::default()),
                    |coordinator| coordinator.mark_queued(revision),
                ) {
                    return None;
                }
            }
            let permit = self.inner.budgets.acquire_scan_permit().await;
            Some((ready, permit))
        };
        let admitted = tokio::select! {
            biased;
            () = &mut abandoned => {
                entry.terminate(
                    CoordinatorEvent::Cancelled {
                        revision,
                        reason: CancelReason::Abandoned,
                    },
                    ExecutionProgress::default(),
                )
                .await;
                return;
            }
            admitted = admitted => admitted,
        };
        let Some((ready, permit)) = admitted else {
            return;
        };
        if request
            .expected_analysis_identity
            .as_ref()
            .is_some_and(|expected| {
                expected
                    != &lingrep_corpus::format_identity(
                        ready.artifact.analysis_identity().as_bytes(),
                    )
            })
        {
            entry
                .terminate(
                    CoordinatorEvent::Failed {
                        revision,
                        failure: AttemptFailure {
                            category: ErrorCategory::AnalysisChanged,
                            message: "The corpus saved with this question has changed. Choose the current corpus and search again.".into(),
                        },
                    },
                    ExecutionProgress::default(),
                )
                .await;
            return;
        }
        {
            let mut state = entry.state.lock().await;
            if !entry.transition(
                &mut state.coordinator,
                Some(ExecutionProgress::default()),
                |coordinator| coordinator.mark_running(revision),
            ) {
                return;
            }
        }
        if cancel.is_cancelled() {
            return;
        }
        let (progress_tx, _) = watch::channel(None::<ScanProgress>);
        let identity = ready.identity.clone();
        let forward = AbortOnDrop(tokio::spawn(forward_progress(
            Arc::clone(&entry),
            revision,
            identity.clone(),
            progress_tx.subscribe(),
        )));
        // What this revision was accepted with, not the registry's ceiling:
        // the reader chose it and the clamp already happened at admission.
        let expected_sentence_count = ready.sentence_count().ok();
        let source = Arc::clone(&request.source);

        let cached = self.cache_entry(&entry.corpus, &ready, &request);
        let permit = Arc::new(permit);
        let scan_cancel = cancel.clone();
        let scan = async {
            let prepared = prepare_scan(self, Arc::clone(&permit), &ready, &request).await;

            match prepared {
                Prepared::Failed(failure) => {
                    drop(forward);
                    ScanTaskResult::Finished(Err(failure))
                }
                Prepared::Ready {
                    compiled,
                    producer,
                    sections,
                    provenance,
                } => {
                    if let Some(saved) = cached.clone() {
                        let registry = self.clone();
                        let ready = ready.clone();
                        let request = request.clone();
                        let provenance = Arc::clone(&provenance);
                        let vectors = crate::patterns::bound_word_vectors(&compiled.matcher);
                        if let Ok(Some(snapshot)) = tokio::task::spawn_blocking(move || {
                            saved.restore(
                                &registry,
                                &ready,
                                revision,
                                &request,
                                &provenance,
                                vectors,
                            )
                        })
                        .await
                        {
                            drop(sections);
                            drop(forward);
                            if let Some(handle) = producer {
                                let _ = handle.await;
                            }
                            return ScanTaskResult::Reused(snapshot);
                        }
                    }
                    let index_reservation = if request.index_results {
                        match self.reserve_index_storage().await {
                            Ok(reservation) => Some(reservation),
                            Err(error) => {
                                drop(sections);
                                drop(forward);
                                if let Some(handle) = producer {
                                    let _ = handle.await;
                                }
                                return ScanTaskResult::Finished(Err(AttemptFailure {
                                    category: ErrorCategory::Execution,
                                    message: error.to_string(),
                                }));
                            }
                        }
                    } else {
                        None
                    };
                    let result = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        run_scan_blocking_with_options(
                            &ready,
                            *compiled,
                            &request,
                            retained,
                            sections,
                            Some(provenance),
                            &cancel,
                            progress_tx,
                            index_reservation,
                        )
                    })
                    .await;
                    drop(forward);

                    if let Some(handle) = producer {
                        let _ = handle.await;
                    }
                    match result {
                        Ok(inner) => ScanTaskResult::Finished(inner),
                        Err(_) => ScanTaskResult::Panicked,
                    }
                }
            }
        };
        tokio::pin!(scan);
        let (scan, cancel_reason) = tokio::select! {
            biased;
            () = &mut abandoned => {
                scan_cancel.cancel();
                (scan.await, CancelReason::Abandoned)
            }
            scan = &mut scan => (scan, CancelReason::Superseded),
        };
        let reused = matches!(scan, ScanTaskResult::Reused(_));
        let resolution = resolve_scan(
            scan,
            revision,
            identity,
            expected_sentence_count,
            source,
            cancel_reason,
        );
        if !reused
            && let Some(saved) = cached.clone()
            && let CoordinatorEvent::Completed { snapshot, .. } = &resolution.event
            && snapshot.oversized_omissions.is_none()
        {
            let snapshot = Arc::clone(snapshot);
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(error) = saved.store(&snapshot) {
                    tracing::warn!(%error, "could not cache question results");
                }
            })
            .await;
        }
        entry.terminate(resolution.event, resolution.progress).await;
    }

    async fn wait_for_ready(
        &self,
        entry: &Entry,
        runtime: &CorpusRuntime,
        revision: RevisionId,
    ) -> Option<ReadyCorpus> {
        let mut readiness = runtime.readiness();
        loop {
            if entry
                .state
                .lock()
                .await
                .coordinator
                .current_attempt()
                .is_none_or(|attempt| attempt.revision != revision)
            {
                return None;
            }
            if let Some(ready) = runtime.ready().await {
                return Some(ready);
            }
            if matches!(*readiness.borrow(), CacheReadiness::Failed { .. }) {
                entry
                    .terminate(
                        CoordinatorEvent::Failed {
                            revision,
                            failure: cache_unavailable_failure(),
                        },
                        ExecutionProgress::default(),
                    )
                    .await;
                return None;
            }
            if readiness.changed().await.is_err() {
                return None;
            }
        }
    }

    pub async fn shutdown(&self) {
        let mut handles = Vec::new();
        for entry in self.inner.entries.lock().await.values() {
            let mut state = entry.state.lock().await;
            if let Some(revision) = state
                .coordinator
                .current_attempt()
                .map(|attempt| attempt.revision)
            {
                entry.transition(&mut state.coordinator, None, |coordinator| {
                    coordinator.apply_terminal(CoordinatorEvent::Cancelled {
                        revision,
                        reason: CancelReason::Shutdown,
                    })
                });
            }
            if let Some(RunningTask { cancel, handle }) = state.task.take() {
                cancel.cancel();
                handles.push(handle);
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            for handle in handles {
                let _ = handle.await;
            }
        })
        .await;
        // Rayon work already running cannot be forcibly terminated. After the
        // deadline, identity checks still prevent any stale publication.
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn forward_progress(
    entry: Arc<Entry>,
    revision: RevisionId,
    corpus_identity: CorpusIdentity,
    mut progress: watch::Receiver<Option<ScanProgress>>,
) {
    while progress.changed().await.is_ok() {
        let Some(update) = progress.borrow_and_update().clone() else {
            continue;
        };
        let state = entry.state.lock().await;
        if state
            .coordinator
            .current_attempt()
            .is_none_or(|attempt| attempt.revision != revision)
        {
            continue;
        }
        entry.publish_live(
            &state.coordinator,
            update.progress,
            LiveSummary {
                revision,
                corpus_identity: corpus_identity.clone(),
                rows: update.rows,
                preview: update.preview,
                examples: update.examples,
                capture_catalog: update.capture_catalog,
                publication_attributes: update.publication_attributes,
            },
        );
    }
}

fn readiness_view(readiness: &CacheReadiness) -> CacheReadinessView {
    match readiness {
        CacheReadiness::Ready { .. } => CacheReadinessView::Ready,
        CacheReadiness::Checking | CacheReadiness::Building { .. } => CacheReadinessView::Building,
        CacheReadiness::Failed { .. } => CacheReadinessView::Failed,
    }
}

impl Entry {
    async fn abandoned(&self) {
        loop {
            let subscribed = self.subscribed.notified();
            tokio::pin!(subscribed);
            subscribed.as_mut().enable();
            self.view_tx.closed().await;
            tokio::select! {
                biased;
                () = &mut subscribed => {}
                () = tokio::time::sleep(ABANDONED_SCAN_GRACE) => {
                    if self.view_tx.receiver_count() == 0 {
                        return;
                    }
                }
            }
        }
    }

    /// Applies `change` and, when it reports a change, publishes the new state
    /// with `progress`, or with the published progress when `progress` is `None`.
    fn transition(
        &self,
        coordinator: &mut RevisionCoordinatorState,
        progress: Option<ExecutionProgress>,
        change: impl FnOnce(&mut RevisionCoordinatorState) -> bool,
    ) -> bool {
        let changed = change(coordinator);
        if changed {
            self.view_tx.send_modify(|view| {
                // A search the reader stopped keeps the totals it had counted.
                let live_summary = view.live_summary.take().filter(|summary| {
                    coordinator.current_attempt().is_some_and(|attempt| {
                        attempt.revision == summary.revision
                            && attempt.phase == AttemptPhase::Cancelled(CancelReason::User)
                    })
                });
                *view = CoordinatorView {
                    state: coordinator.clone(),
                    progress: progress.unwrap_or(view.progress),
                    live_summary,
                };
            });
        }
        changed
    }

    async fn terminate(&self, event: CoordinatorEvent, progress: ExecutionProgress) {
        let mut state = self.state.lock().await;
        self.transition(&mut state.coordinator, Some(progress), |coordinator| {
            coordinator.apply_terminal(event)
        });
    }

    fn publish_live(
        &self,
        state: &RevisionCoordinatorState,
        progress: ExecutionProgress,
        live_summary: LiveSummary,
    ) {
        self.view_tx.send_replace(CoordinatorView {
            state: state.clone(),
            progress,
            live_summary: Some(live_summary),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::scan::{
        DEFAULT_BATCH_SIZE, WatchProgress, classify_execution_error, execution_failure,
        integrity_failure, run_scan_blocking,
    };
    use super::*;
    use crate::patterns::compile_web_pattern;
    use crate::result_index::{ConcordanceOrder, SortScope, SortedIndex};
    use crate::revision::AttemptPhase;
    use crate::revision_status::project_revision_status;
    use crate::section_tally::{SectionAvailability, SectionRefusal};
    use crate::snapshot::{
        CompoundCategory, Compounds, MatchRef, PatternDescriptor, PatternKey, PatternOrigin,
    };
    use crate::snapshot_sink::{SectionScanState, SnapshotSink};
    use lingrep_core::execution::{
        ExecutionError, ExecutionLimits, MatchSink, OversizedSentenceOmissions, PolicySelection,
        ProgressSink, RunOutcome, SentenceAdmission, SentenceBatchSource,
    };
    use lingrep_core::fsm::policy_program::Overlaps;
    use lingrep_core::testing::execution::execute_fixture;
    use lingrep_core::token_match::TokenInfo;

    /// A minimal `CorpusSlot` for tests that need one only to admit an entry,
    /// not to exercise a particular corpus's content.
    fn test_slot() -> CorpusSlot {
        let context = Arc::new(crate::server_context::ServerContext::new("/tmp/dict").unwrap());
        let runtime = Arc::new(CorpusRuntime::new(context, "unused-corpus").unwrap());
        CorpusSlot::new(CorpusName::default_key(), runtime, "unused-corpus".into())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn result_cache_survives_restart_and_rejects_incompatible_or_partial_results() {
        let (dir, _) = tiny_ready_corpus(41);
        let context = Arc::new(crate::server_context::ServerContext::new("/tmp/dict").unwrap());
        let runtime = CorpusRuntime::open(dir.path().join("unit.lingcorpus"), context)
            .await
            .unwrap();
        let slot = CorpusSlot::new(CorpusName::default_key(), Arc::new(runtime), "unit".into());
        let cache = tempfile::tempdir().unwrap();
        let open = || {
            CoordinatorRegistry::new(3)
                .with_result_cache(&cache.path().join("private"))
                .unwrap()
        };
        let owner = uuid::Uuid::new_v4();
        let query = RevisionRequest {
            source: "p := word:[].".into(),
            index_results: true,
            cache_namespace: Some(owner),
            ..Default::default()
        };
        let run = async |registry: &CoordinatorRegistry, request: RevisionRequest| {
            let id = WorkbenchId::new(uuid::Uuid::new_v4().to_string());
            registry
                .accept_revision(id.clone(), &slot, request)
                .await
                .unwrap();
            let mut rx = registry.subscribe(&id).await.unwrap();
            tokio::time::timeout(
                Duration::from_secs(10),
                rx.wait_for(|v| v.state.displayed_snapshot().is_some()),
            )
            .await
            .unwrap()
            .unwrap()
            .state
            .displayed_snapshot_arc()
            .unwrap()
            .clone()
        };
        let initial = open();
        let first = run(&initial, query.clone()).await;
        initial.shutdown().await;
        drop(initial);
        let file = std::fs::read_dir(cache.path().join("private"))
            .unwrap()
            .filter_map(Result::ok)
            .find(|e| e.path().extension().is_some_and(|s| s == "result"))
            .unwrap()
            .path();
        let registry = open();
        let (a, b) = tokio::join!(run(&registry, query.clone()), run(&registry, query.clone()));
        let cache = registry.inner.cache.as_ref().unwrap();
        let hits = || cache.hits.load(Ordering::Relaxed);
        assert_eq!(hits(), 2);
        for result in [&a, &b] {
            assert_eq!(result.match_refs, first.match_refs);
            assert_eq!(result.patterns, first.patterns);
            assert_eq!(result.capture_catalog, first.capture_catalog);
            assert_eq!(result.sections, first.sections);
        }
        let mut damaged = std::fs::read(&file).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        std::fs::write(&file, damaged).unwrap();
        run(&registry, query.clone()).await;
        std::fs::write(file, b"incomplete").unwrap();
        run(&registry, query.clone()).await;
        let mut changed = query.clone();
        changed.cache_namespace = Some(uuid::Uuid::new_v4());
        run(&registry, changed).await;
        let mut changed = query.clone();
        changed.source = "changed := [].".into();
        run(&registry, changed).await;
        let mut changed = query.clone();
        changed.pattern = Some("p".into());
        run(&registry, changed).await;
        let mut changed = query.clone();
        changed.search_scope = crate::search_scope::SearchScope::Document(0);
        run(&registry, changed).await;
        let mut changed = query.clone();
        changed.run_options.overlaps = Overlaps::Keep;
        run(&registry, changed).await;
        assert_eq!(hits(), 2);
        run(&registry, query.clone()).await;
        assert_eq!(hits(), 3);
        cache.make_room(cache.limit).unwrap();
        run(&registry, query).await;
        assert_eq!(hits(), 3);
        let key = PatternKey::new(0).unwrap();
        assert_eq!(
            a.result_index
                .as_ref()
                .unwrap()
                .at_rank(key, 40, 1)
                .await
                .unwrap(),
            first
                .result_index
                .as_ref()
                .unwrap()
                .at_rank(key, 40, 1)
                .await
                .unwrap()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn indexed_scan_keeps_every_occurrence_without_a_second_sample() {
        let (_dir, ready) = tiny_ready_corpus(90);
        let (plain, indexed, preview) = tokio::task::spawn_blocking(move || {
            let scan = |indexed| {
                let (progress_tx, progress_rx) = watch::channel(None::<ScanProgress>);
                let request = RevisionRequest {
                    index_results: indexed,
                    ..RevisionRequest::default()
                };
                let sink = run_scan_blocking_with_options(
                    &ready,
                    crate::patterns::compile_web_pattern("p := [].").unwrap(),
                    &request,
                    Retained::within(None, 2),
                    no_sections(),
                    None,
                    &CancellationFlag::new(),
                    progress_tx,
                    indexed.then(|| {
                        Arc::new(TempBudget::new(DISK_BUDGET))
                            .try_reserve(DISK_BUDGET)
                            .unwrap()
                            .into()
                    }),
                )
                .unwrap()
                .1;
                let live = progress_rx.borrow().clone().unwrap();
                (sink, live)
            };
            let (plain, plain_live) = scan(false);
            let (indexed, indexed_live) = scan(true);
            assert!(plain_live.publication_attributes.is_empty());
            assert_eq!(
                indexed_live.publication_attributes,
                indexed.publication_attributes()
            );
            assert!(indexed.refs().is_empty());
            assert_eq!(plain.patterns(), indexed.patterns());
            assert_eq!(plain.capture_catalog(), indexed.capture_catalog());
            assert!(plain.result_index().is_none());
            assert!(plain.preview().is_empty());
            assert_eq!(
                indexed
                    .publication_attributes()
                    .iter()
                    .map(AttributeKey::as_str)
                    .collect::<Vec<_>>(),
                ["surface", "text"]
            );
            assert_eq!(
                indexed.result_index().unwrap().publication_attributes(),
                indexed.publication_attributes().as_ref()
            );
            let preview = indexed.preview().to_vec();
            (
                plain.refs().to_vec(),
                indexed.into_result_index().unwrap(),
                preview,
            )
        })
        .await
        .unwrap();
        let key = PatternKey::new(0).unwrap();
        assert_eq!(plain.len(), 2);
        assert_eq!(indexed.count(key, None).await.unwrap(), 90);
        assert_eq!(preview.len(), 30);
        let last = indexed.at_rank(key, 89, 10).await.unwrap();
        assert_eq!(last.len(), 1);
        assert_eq!(last[0], indexed.reference(89).await.unwrap().unwrap());
        assert!(indexed.at_rank(key, 90, 1).await.unwrap().is_empty());
        for (sequence, row) in preview.into_iter().enumerate() {
            assert_eq!(row.sequence, sequence as u64);
            assert_eq!(indexed.reference(sequence as u64).await.unwrap(), Some(row));
        }
    }

    #[tokio::test]
    async fn user_cancellation_is_revision_bound_terminal_and_preserves_displayed_evidence() {
        let registry = CoordinatorRegistry::new(2);
        let workbench = WorkbenchId::new("cancel");
        let entry = registry.entry(&workbench, &test_slot()).await;
        let retained = snapshot(&workbench, RevisionId(1));
        let cancellation = CancellationFlag::new();
        {
            let mut state = entry.state.lock().await;
            state.coordinator.accept(
                RevisionId(1),
                "p := [].".into(),
                CacheReadinessView::Ready,
                Default::default(),
            );
            state
                .coordinator
                .apply_terminal(CoordinatorEvent::Completed {
                    revision: RevisionId(1),
                    snapshot: retained.clone(),
                });
            entry.transition(
                &mut state.coordinator,
                Some(ExecutionProgress::default()),
                |coordinator| {
                    coordinator.accept(
                        RevisionId(2),
                        "p := [].".into(),
                        CacheReadinessView::Ready,
                        Default::default(),
                    )
                },
            );
            state.task = Some(RunningTask {
                cancel: cancellation.clone(),
                handle: tokio::spawn(async {}),
            });
        }
        assert!(!registry.cancel(&workbench, RevisionId(1)).await.unwrap());
        assert!(!cancellation.is_cancelled());
        assert!(registry.cancel(&workbench, RevisionId(2)).await.unwrap());
        assert!(cancellation.is_cancelled());
        assert!(!registry.cancel(&workbench, RevisionId(2)).await.unwrap());
        let view = registry.snapshot(&workbench).await.unwrap();
        assert_eq!(
            view.state.current_attempt().unwrap().phase,
            AttemptPhase::Cancelled(CancelReason::User)
        );
        assert_eq!(view.state.displayed_snapshot(), Some(retained.as_ref()));
        let mut state = entry.state.lock().await;
        assert!(
            !state
                .coordinator
                .apply_terminal(CoordinatorEvent::Completed {
                    revision: RevisionId(2),
                    snapshot: retained
                })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn each_stream_departure_starts_a_full_abandonment_grace_period() {
        use futures::poll;
        let entry = new_entry(&test_slot(), 0);
        let abandoned = entry.abandoned();
        tokio::pin!(abandoned);
        assert!(poll!(&mut abandoned).is_pending());
        tokio::time::advance(Duration::from_secs(25)).await;
        let receiver = entry.view_tx.subscribe();
        entry.subscribed.notify_waiters();
        assert!(poll!(&mut abandoned).is_pending());
        tokio::time::advance(Duration::from_secs(20)).await;
        assert!(poll!(&mut abandoned).is_pending());
        drop(receiver);
        assert!(poll!(&mut abandoned).is_pending());
        tokio::time::advance(
            ABANDONED_SCAN_GRACE
                .checked_sub(Duration::from_secs(1))
                .unwrap(),
        )
        .await;
        assert!(poll!(&mut abandoned).is_pending());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(poll!(&mut abandoned).is_ready());
    }

    #[tokio::test]
    #[ignore = "requires LINGREP_CADDY_BINARY; checks real HTTP disconnects and a 30-second grace period"]
    async fn caddy_default_streaming_releases_the_abandonment_permit() {
        use axum::{
            Router,
            response::sse::{Event, Sse},
            routing::get,
        };
        use futures::{FutureExt, StreamExt};
        use std::convert::Infallible;
        use std::process::{Command, Stdio};
        use std::time::Instant;
        use tokio::net::TcpListener;
        struct Proxy(std::process::Child);
        impl Drop for Proxy {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let binary = std::env::var("LINGREP_CADDY_BINARY")
            .expect("set LINGREP_CADDY_BINARY to a Caddy executable");
        let entry = Arc::new(new_entry(&test_slot(), 0));
        let handler_entry = Arc::clone(&entry);
        let app = Router::new().route(
            "/events",
            get(move || {
                let entry = Arc::clone(&handler_entry);
                async move {
                    let receiver = entry.view_tx.subscribe();
                    entry.subscribed.notify_waiters();
                    Sse::new(
                        tokio_stream::wrappers::WatchStream::new(receiver)
                            .map(|_| Ok::<_, Infallible>(Event::default().data("running"))),
                    )
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("Caddyfile");
        std::fs::write(&config, format!("{{\n admin off\n auto_https off\n persist_config off\n}}\nhttp://127.0.0.1:{port} {{\n bind 127.0.0.1\n reverse_proxy {upstream} {{\n }}\n}}\n")).unwrap();
        let log = std::fs::File::create(directory.path().join("caddy.log")).unwrap();
        let proxy = Proxy(
            Command::new(&binary)
                .args(["run", "--adapter", "caddyfile", "--config"])
                .arg(&config)
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        let result = std::panic::AssertUnwindSafe(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if tokio::net::TcpStream::connect(("127.0.0.1", port))
                        .await
                        .is_ok()
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("Caddy must listen");
            let permits = Arc::new(tokio::sync::Semaphore::new(1));
            let held = Arc::clone(&permits).acquire_owned().await.unwrap();
            let worker_entry = Arc::clone(&entry);
            let worker = tokio::spawn(async move {
                worker_entry.abandoned().await;
                drop(held);
            });
            let mut response = reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(format!("http://127.0.0.1:{port}/events"))
                .send()
                .await
                .unwrap();
            assert!(response.status().is_success());
            assert!(
                tokio::time::timeout(Duration::from_secs(5), response.chunk())
                    .await
                    .expect("the initial SSE event must be flushed")
                    .unwrap()
                    .is_some()
            );
            assert_eq!(entry.view_tx.receiver_count(), 1);
            let departure = Instant::now();
            drop(response);
            let next_session = tokio::time::timeout(
                ABANDONED_SCAN_GRACE + Duration::from_secs(5),
                Arc::clone(&permits).acquire_owned(),
            )
            .await
            .expect("a second session must acquire the released permit")
            .unwrap();
            assert!(
                departure.elapsed()
                    >= ABANDONED_SCAN_GRACE
                        .checked_sub(Duration::from_secs(1))
                        .unwrap()
            );
            assert_eq!(entry.view_tx.receiver_count(), 0);
            drop(next_session);
            worker.await.unwrap();
        })
        .catch_unwind()
        .await;
        drop(proxy);
        server.abort();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    #[tokio::test]
    async fn cancelled_pattern_tasks_retain_slots_until_blocking_work_finishes() {
        let registry = CoordinatorRegistry::new(10);
        let runtime_thread = std::thread::current().id();
        let (started, mut starts) = tokio::sync::mpsc::unbounded_channel();
        let mut releases = Vec::new();
        let mut workers = Vec::new();
        for _ in 0..2 {
            let registry = registry.clone();
            let started = started.clone();
            let (release, wait) = std::sync::mpsc::channel();
            releases.push(release);
            workers.push(tokio::spawn(async move {
                registry
                    .pattern_task(move || {
                        let thread = std::thread::current().id();
                        let compiled = compile_web_pattern("p := [text=x].").unwrap();
                        started.send(thread).unwrap();
                        wait.recv_timeout(std::time::Duration::from_secs(5))
                            .expect("pattern task was not released");
                        compiled
                    })
                    .await
                    .unwrap()
            }));
        }
        for _ in 0..2 {
            assert_ne!(
                tokio::time::timeout(std::time::Duration::from_secs(10), starts.recv())
                    .await
                    .expect("pattern task did not start")
                    .unwrap(),
                runtime_thread
            );
        }
        for worker in workers {
            worker.abort();
            assert!(matches!(worker.await, Err(error) if error.is_cancelled()));
        }
        let refused = registry.pattern_task(|| ()).await;
        for release in releases {
            release.send(()).unwrap();
        }
        assert!(matches!(refused, Err(PatternTaskError::Busy)));
        let all = tokio::time::timeout(
            Duration::from_secs(10),
            registry
                .inner
                .budgets
                .compiling
                .clone()
                .acquire_many_owned(2),
        )
        .await
        .expect("pattern slots were not released")
        .unwrap();
        drop(all);
        registry
            .pattern_task(|| compile_web_pattern("p := [text=x].").unwrap())
            .await
            .unwrap();
    }

    #[test]
    fn batch_output_failure_explains_the_pattern_remedy() {
        let failure = classify_execution_error(&ExecutionError::Matching(
            lingrep_core::fsm::BoundExecutionError::Resource(
                lingrep_core::fsm::MatchResourceError::BatchOutput { limit: 1024 },
            ),
        ));
        assert_eq!(failure.category, ErrorCategory::Execution);
        assert!(failure.message.contains("1024"));
        assert!(failure.message.contains("Narrow the pattern"));
        assert!(!failure.message.contains("ordering constraint"));
    }

    #[test]
    fn graph_resource_failure_preserves_the_pattern_and_remedy() {
        let failure = classify_execution_error(&ExecutionError::Matching(
            lingrep_core::fsm::BoundExecutionError::Resource(
                lingrep_core::fsm::MatchResourceError::Sentence {
                    pattern: "connected".into(),
                    resource: lingrep_core::fsm::SentenceResource::GraphAssignments,
                    limit: 65_536,
                },
            ),
        ));
        assert_eq!(failure.category, ErrorCategory::Execution);
        assert!(failure.message.contains("connected"));
        assert!(failure.message.contains("ordering constraint"));
    }

    #[test]
    fn result_budget_failure_explains_partial_counts_and_server_recovery() {
        let error = ExecutionError::SinkLimit(
            crate::result_index::ResultIndexError::BudgetExceeded.to_string(),
        );
        let failure = classify_execution_error(&error);
        assert_eq!(failure.category, ErrorCategory::ResultLimit);
        assert!(failure.message.contains("Counts are partial"));
        assert!(failure.message.contains("--result-storage-mib"));
    }

    #[test]
    fn compound_limit_failure_is_a_result_limit_naming_the_option() {
        let error =
            ExecutionError::SinkLimit(crate::derived_patterns::CompoundLimitExceeded.to_string());
        let failure = classify_execution_error(&error);
        assert_eq!(failure.category, ErrorCategory::ResultLimit);
        assert!(failure.message.contains("Derive compounds"));
    }

    #[test]
    fn resource_limit_message_includes_sizes_without_the_source_path() {
        let failure = classify_execution_error(&ExecutionError::TokenizedSentenceTooLarge {
            ordinal: 3,
            actual: 123,
            limit: 100,
            source_name: Some("/srv/private/corpus.md".into()),
        });
        assert_eq!(failure.category, ErrorCategory::Execution);
        assert!(failure.message.contains("123"));
        assert!(failure.message.contains("100"));
        assert!(failure.message.contains("server operator"));
        assert!(!failure.message.contains("/srv"));
    }

    #[test]
    fn execution_failure_is_a_generic_execution_error() {
        assert_eq!(
            execution_failure(),
            AttemptFailure {
                category: ErrorCategory::Execution,
                message: "Search again. If the run fails again, ask the server operator to check the logs.".into(),
            }
        );
    }

    #[test]
    fn cache_unavailable_failure_is_a_cache_error() {
        assert_eq!(
            cache_unavailable_failure(),
            AttemptFailure {
                category: ErrorCategory::Cache,
                message: "The corpus cache is unavailable.".into(),
            }
        );
    }

    #[test]
    fn corrupt_cache_decode_classifies_as_integrity() {
        use lingrep_core::execution::ExecutionError;
        use std::io;
        assert_eq!(
            classify_execution_error(&ExecutionError::Cache(io::Error::other("bad decode"))),
            integrity_failure()
        );
        assert_eq!(integrity_failure().category, ErrorCategory::Integrity);
    }

    #[test]
    fn a_sink_error_stays_a_generic_execution_failure() {
        use lingrep_core::execution::ExecutionError;
        assert_eq!(
            classify_execution_error(&ExecutionError::Sink("boom".into())),
            execution_failure()
        );
        assert_eq!(
            classify_execution_error(&ExecutionError::InvalidLimit {
                field: "logical_batch_sentences",
                message: "must be greater than zero".into(),
            }),
            execution_failure()
        );
    }

    #[test]
    fn a_transition_publishes_the_changed_state_with_the_given_progress() {
        let entry = new_entry(&test_slot(), 0);
        let mut rx = entry.view_tx.subscribe();
        let mut state = RevisionCoordinatorState::default();
        let progress = ExecutionProgress {
            sentences_admitted: 4,
            sentences_matched: 4,
            tokens_scanned: 9,
            matches_found: 1,
            records_emitted: 1,
        };

        assert!(entry.transition(&mut state, Some(progress), |coordinator| {
            coordinator.accept(
                RevisionId(1),
                "p := [upos=NOUN].".into(),
                CacheReadinessView::Ready,
                Default::default(),
            )
        }));

        let view = rx.borrow_and_update().clone();
        assert_eq!(view.state, state);
        assert_eq!(view.progress, progress);
        assert!(view.live_summary.is_none());

        assert!(!entry.transition(&mut state, None, |coordinator| {
            coordinator.mark_queued(RevisionId(2))
        }));
        assert!(!rx.has_changed().unwrap());
    }

    fn tiny_ready_corpus(verb_sentences: usize) -> (tempfile::TempDir, ReadyCorpus) {
        use lingrep_core::token_match::TokenInfo;
        let sentence = vec![TokenInfo::default().with_orth("食べる").with_pos("VERB")];
        crate::corpus_runtime::test_ready_corpus(vec![sentence; verb_sentences])
    }

    #[test]
    fn a_scan_over_an_attribute_the_corpus_lacks_states_it_with_the_results() {
        let (_dir, ready) = tiny_ready_corpus(1);
        let (progress_tx, _progress_rx) = watch::channel(None::<ScanProgress>);
        let (_, sink, _) = run_scan_blocking(
            &ready,
            crate::patterns::compile_web_pattern("p := [dep.rel=nsubj].").unwrap(),
            5,
            no_sections(),
            &CancellationFlag::new(),
            progress_tx,
        )
        .unwrap();
        let unavailable = sink
            .unavailable_attributes()
            .cloned()
            .expect("recorded by the scan");
        assert_eq!(
            unavailable
                .keys
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["dep.rel"]
        );

        let workbench = WorkbenchId::new("wb");
        let mut state = RevisionCoordinatorState::default();
        assert!(state.accept(
            RevisionId(1),
            "p := [dep.rel=nsubj].".into(),
            CacheReadinessView::Ready,
            Default::default()
        ));
        let mut snapshot = (*snapshot(&workbench, RevisionId(1))).clone();
        snapshot.unavailable_attributes = Some(unavailable);
        assert!(state.apply_terminal(CoordinatorEvent::Completed {
            revision: RevisionId(1),
            snapshot: Arc::new(snapshot),
        }));
        let status = project_revision_status(Some(&CoordinatorView {
            state,
            progress: ExecutionProgress::default(),
            live_summary: None,
        }));
        assert_eq!(status.notices.len(), 1);
        assert_eq!(status.notices[0].key, "status.attribute_unavailable");
        assert!(
            status.notices[0].text.contains("does not carry `dep.rel`"),
            "{:?}",
            status.notices
        );
    }

    #[test]
    fn run_scan_blocking_completes_and_counts_every_match() {
        let (_dir, ready) = tiny_ready_corpus(3);
        let (progress_tx, mut progress_rx) = watch::channel(None::<ScanProgress>);
        let cancel = CancellationFlag::new();
        let (outcome, sink, omissions) = run_scan_blocking(
            &ready,
            crate::patterns::compile_web_pattern("verb := [upos=VERB].").unwrap(),
            5,
            no_sections(),
            &cancel,
            progress_tx,
        )
        .unwrap();
        assert!(omissions.is_none());
        assert!(matches!(outcome, RunOutcome::Completed(_)));
        assert_eq!(sink.patterns()[0].name, "verb");
        assert_eq!(sink.patterns()[0].exact_total, 3);
        let live = progress_rx
            .borrow_and_update()
            .clone()
            .expect("the completed logical batch publishes a live prefix");
        assert_eq!(
            live.rows.as_ref(),
            [LivePatternTotal {
                name: Arc::from("verb"),
                total: 3,
            }]
        );
        assert_eq!(live.progress.records_emitted, 3);
    }

    #[test]
    fn cli_arguments_name_the_artifact_clause_and_non_catalog_overlaps() {
        let (_dir, ready) = tiny_ready_corpus(1);
        for (clause, overlaps, expected) in [
            (
                None,
                Overlaps::Catalog,
                "--patterns query.lx --corpus './unit.lingcorpus'",
            ),
            (
                Some("@document.author = 'x'"),
                Overlaps::Keep,
                "--patterns query.lx --corpus './unit.lingcorpus' --where '@document.author = '\\''x'\\''' --overlaps keep",
            ),
            (
                None,
                Overlaps::Longest,
                "--patterns query.lx --corpus './unit.lingcorpus' --overlaps longest",
            ),
        ] {
            assert_eq!(
                super::scan::cli_arguments(&ready, clause, overlaps),
                expected
            );
        }
    }

    #[test]
    fn scan_options_survive_into_the_published_snapshot() {
        let (_dir, ready) = tiny_ready_corpus(3);
        let output =
            crate::patterns::compile_web_pattern("category: \"S1A\"\na := [upos=VERB].").unwrap();
        let (progress_tx, _) = watch::channel(None::<ScanProgress>);
        let request = RevisionRequest {
            run_options: RunOptions {
                compounds: Compounds::Derive(CompoundCategory::SourceCategories),
                policy_drops: false,
                document_reach: true,
                overlaps: Overlaps::Keep,
            },
            ..RevisionRequest::default()
        };
        let (outcome, sink, omissions) = run_scan_blocking_with_options(
            &ready,
            output,
            &request,
            Retained::within(None, 5),
            no_sections(),
            None,
            &CancellationFlag::new(),
            progress_tx,
            None,
        )
        .unwrap();
        assert!(omissions.is_none());
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((outcome, sink, omissions))),
            RevisionId(1),
            ready.identity.clone(),
            None,
            std::sync::Arc::from("category: \"S1A\"\na := [upos=VERB]."),
            CancelReason::Superseded,
        );
        let CoordinatorEvent::Completed { snapshot, .. } = resolution.event else {
            panic!("completed options should publish");
        };
        assert_eq!(snapshot.run_options, request.run_options);
        assert!(snapshot.documents.is_some());
        assert_eq!(
            snapshot.cli_arguments,
            "--patterns query.lx --corpus './unit.lingcorpus' --overlaps keep"
        );
    }

    #[test]
    fn derived_compounds_do_not_fail_the_scan_that_derives_them() {
        use lingrep_core::token_match::TokenInfo;
        let (_dir, ready) = crate::corpus_runtime::test_ready_corpus(vec![vec![
            TokenInfo::default().with_orth("甲").with_pos("NOUN"),
            TokenInfo::default().with_orth("乙").with_pos("NOUN"),
        ]]);
        let (progress_tx, _) = watch::channel(None::<ScanProgress>);
        let request = RevisionRequest {
            run_options: RunOptions {
                compounds: Compounds::Derive(CompoundCategory::Compound),
                ..RunOptions::default()
            },
            ..RevisionRequest::default()
        };
        let (outcome, sink, omissions) = run_scan_blocking_with_options(
            &ready,
            crate::patterns::compile_web_pattern("w := [].").unwrap(),
            &request,
            Retained::within(None, 5),
            no_sections(),
            None,
            &CancellationFlag::new(),
            progress_tx,
            None,
        )
        .expect("a derived chain is published output, not an over-count");
        assert!(matches!(outcome, RunOutcome::Completed(_)));
        assert!(omissions.is_none());
        assert_eq!(
            sink.patterns().len(),
            2,
            "one authored pattern and one derived chain"
        );
        assert_eq!(sink.patterns()[0].exact_total, 2);
        assert_eq!(sink.patterns()[1].exact_total, 1);
    }

    #[test]
    fn live_progress_is_cumulative_and_rate_limited_before_publication() {
        let (progress_tx, mut progress_rx) = watch::channel(None::<ScanProgress>);
        let mut progress = WatchProgress::new(progress_tx, Duration::MAX);
        let mut sink =
            SnapshotSink::new(0, vec![("p".into(), Box::default())], no_sections()).unwrap();
        sink.patterns_mut()[0].exact_total = 1;

        progress.update(ExecutionProgress::default(), &sink);
        sink.patterns_mut()[0].exact_total = 9;
        progress.update(
            ExecutionProgress {
                matches_found: 9,
                records_emitted: 9,
                ..ExecutionProgress::default()
            },
            &sink,
        );

        let first = progress_rx
            .borrow_and_update()
            .clone()
            .expect("first prefix snapshot");
        assert_eq!(first.rows[0].total, 1);

        progress.interval = Duration::ZERO;
        progress.update(
            ExecutionProgress {
                matches_found: 9,
                records_emitted: 9,
                ..ExecutionProgress::default()
            },
            &sink,
        );
        let latest = progress_rx
            .borrow_and_update()
            .clone()
            .expect("replacement prefix snapshot");
        assert_eq!(latest.rows[0].total, 9);
        assert_eq!(latest.progress.records_emitted, 9);
    }

    #[test]
    fn workbench_projection_enforces_projected_residency() {
        let token = TokenInfo::default().with_lemma("x".repeat(600_000));
        let (_dir, ready) = crate::corpus_runtime::test_ready_corpus(vec![vec![token; 64]]);
        let compiled = crate::patterns::compile_web_pattern("p := ^ []+ $.").unwrap();
        assert!(compiled.matcher.execution_attributes().is_empty());

        let (progress_tx, _rx) = watch::channel(None::<ScanProgress>);
        let (outcome, sink, omissions) = run_scan_blocking(
            &ready,
            crate::patterns::compile_web_pattern("p := ^ []+ $.").unwrap(),
            5,
            no_sections(),
            &CancellationFlag::new(),
            progress_tx,
        )
        .expect("zero-column projection fits below the resident ceiling");

        assert!(matches!(outcome, RunOutcome::Completed(_)));
        assert_eq!(sink.observed_sentences(), 1);
        assert_eq!(sink.patterns()[0].exact_total, 1);
        assert!(omissions.is_none());

        let lemma_source = "p := ^ [lemma~x]+ $.";
        let lemma = crate::patterns::compile_web_pattern(lemma_source).unwrap();
        assert_eq!(
            lemma.matcher.execution_attributes(),
            [AttributeKey::new("lemma").unwrap()]
        );
        let bound = lemma
            .matcher
            .bind_with_projection(
                &ready.artifact.token_schema().unwrap(),
                lemma.matcher.execution_attributes(),
            )
            .unwrap();
        let mut projected = ready
            .artifact
            .bound_sentence_source(bound.projection())
            .unwrap();
        let error = projected
            .next_batch(&ExecutionLimits::default())
            .expect_err("the demanded lemma still exceeds the resident ceiling");
        let ExecutionError::TokenizedSentenceTooLarge { actual, limit, .. } = error else {
            panic!("expected TokenizedSentenceTooLarge, got {error:?}");
        };
        assert!(actual > limit);
    }

    /// A corpus whose second sentence cannot be materialized under the
    /// default resident bound must not fail the run: the sentence is omitted
    /// and the completed scan carries the omission summary for the banner.
    #[test]
    fn run_scan_blocking_omits_oversized_sentences_and_reports_them() {
        let token = TokenInfo::default().with_lemma("x".repeat(600_000));
        let small = TokenInfo::default()
            .with_orth("食べる")
            .with_pos("VERB")
            .with_lemma("食べる");
        // 64 x 600k chars > 32 MiB resident bound.
        let sentences = vec![
            vec![small; 2],
            vec![token; 64],
            vec![TokenInfo::default(); 1],
        ];
        let (_dir, ready) = crate::corpus_runtime::test_ready_corpus(sentences);
        let (progress_tx, _rx) = watch::channel(None::<ScanProgress>);
        // Demand the fat attribute: an empty projection would never
        // materialize it, so the resident bound would never trip (projection-
        // based admission, per workbench_projection_enforces_projected_residency).
        let (outcome, sink, omissions) = run_scan_blocking(
            // Match any nonempty lemma. The third (default) sentence has no
            // lemma at all, so only the two small sentences can match.
            &ready,
            crate::patterns::compile_web_pattern("p := ^ [lemma~/.+/]+ $.").unwrap(),
            5,
            no_sections(),
            &CancellationFlag::new(),
            progress_tx,
        )
        .expect("the oversized sentence is omitted, not fatal");
        assert!(matches!(outcome, RunOutcome::Completed(_)));
        // Only sentence 0 matches (both its tokens carry the demanded lemma);
        // sentence 1 is omitted for residency, sentence 2 has no lemma.
        assert_eq!(sink.patterns()[0].exact_total, 1);
        let omissions = omissions.expect("completion reports the omissions");
        assert_eq!(omissions.count, 1);
        assert_eq!(omissions.first_ordinal, 1);
        assert!(omissions.first_actual > omissions.limit);
        assert!(omissions.first_source_name.is_some());
    }

    /// The completed status projects the omission summary into a banner the
    /// user sees with the results.
    #[test]
    fn completed_status_carries_the_omission_banner() {
        let workbench = WorkbenchId::new("wb");
        let mut state = RevisionCoordinatorState::default();
        assert!(state.accept(
            RevisionId(1),
            "p := [upos=NOUN].".into(),
            CacheReadinessView::Ready,
            Default::default()
        ));
        let mut snapshot = (*snapshot(&workbench, RevisionId(1))).clone();
        snapshot.oversized_omissions = Some(OversizedSentenceOmissions {
            count: 1,
            first_ordinal: 338_066,
            first_source_name: Some(std::sync::Arc::from("00027.md")),
            first_actual: 36_933_888,
            limit: 33_554_432,
        });
        assert!(state.apply_terminal(CoordinatorEvent::Completed {
            revision: RevisionId(1),
            snapshot: Arc::new(snapshot),
        }));
        let status = project_revision_status(Some(&CoordinatorView {
            state,
            progress: ExecutionProgress::default(),
            live_summary: None,
        }));
        let notice = status.notices.first().expect("banner present").text.clone();
        assert!(notice.contains("1 oversized sentence"), "{notice}");
        assert!(
            notice.contains("338066") || notice.contains("338,066"),
            "{notice}"
        );
    }

    /// A completed count check must not invalidate the run for omitted
    /// sentences: matched + omitted equals the artifact's sentence total.
    #[test]
    fn resolve_scan_counts_omitted_sentences_toward_completion_integrity() {
        let sink = completed_sink(6);
        let report = lingrep_core::execution::ExecutionReport {
            counts: lingrep_core::execution::ExecutionProgress {
                sentences_admitted: 6,
                ..Default::default()
            },
            ..Default::default()
        };
        let omissions = OversizedSentenceOmissions {
            count: 1,
            first_ordinal: 4,
            first_source_name: None,
            first_actual: 36_933_888,
            limit: 33_554_432,
        };
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((RunOutcome::Completed(report), sink, Some(omissions)))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            Some(7),
            std::sync::Arc::from(""),
            CancelReason::Superseded,
        );
        assert!(
            matches!(resolution.event, CoordinatorEvent::Completed { .. }),
            "{:#?}",
            resolution.event
        );

        // Without the omission allowance, the same totals still hard-fail.
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Completed(lingrep_core::execution::ExecutionReport {
                    counts: lingrep_core::execution::ExecutionProgress {
                        sentences_admitted: 6,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                completed_sink(6),
                None,
            ))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            Some(7),
            std::sync::Arc::from(""),
            CancelReason::Superseded,
        );
        assert!(matches!(resolution.event, CoordinatorEvent::Failed { .. }));
    }

    /// A section state over an empty vocabulary: always admitted, so the sweep
    /// runs and every sentence lands in the `None` slot. Used where the test is
    /// about something other than sections but the gates still apply.
    fn no_sections() -> SectionScanState {
        SectionScanState::Building(Box::new(
            crate::section_tally::build(
                &[],
                1,
                crate::section_tally::SpanEvents::from_events(vec![]),
            )
            .expect("an empty vocabulary always fits"),
        ))
    }

    fn test_location(ordinal: u64) -> lingrep_core::execution::SentenceLocation {
        lingrep_core::execution::SentenceLocation {
            lookaround_divisions: None,
            source_metadata: None,
            corpus_sentence_ordinal: ordinal,
            document_id: lingrep_core::corpus::DocumentId::new(0),
            document_ordinal: 0,
            document_sentence_ordinal: ordinal,
            source_name: "".into(),
        }
    }

    /// A sink that observed `sentences` published sentences and was finalized,
    /// so only the property under test can fail a gate.
    fn test_sink(sentences: u64) -> SnapshotSink {
        let mut sink =
            SnapshotSink::new(5, vec![("p".to_string(), Box::default())], no_sections()).unwrap();
        for ordinal in 0..sentences {
            sink.push(&test_location(ordinal), &(&[] as &[TokenInfo]), &[])
                .unwrap();
        }
        sink
    }

    fn test_sink_without_sections(sentences: u64) -> SnapshotSink {
        let mut sink = SnapshotSink::new(
            5,
            vec![("p".to_string(), Box::default())],
            SectionScanState::Refused(SectionRefusal {
                labels: 1_000_000,
                patterns: 1,
            }),
        )
        .unwrap();
        for ordinal in 0..sentences {
            sink.push(&test_location(ordinal), &(&[] as &[TokenInfo]), &[])
                .unwrap();
        }
        sink
    }

    fn completion_report(sentences: u64) -> lingrep_core::execution::ExecutionReport {
        lingrep_core::execution::ExecutionReport {
            counts: lingrep_core::execution::ExecutionProgress {
                sentences_admitted: sentences,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// The control for the gate tests below: same shape, agreeing counts, so a
    /// `Failed` elsewhere can only come from the disagreement under test.
    #[test]
    fn a_finalized_sink_whose_count_agrees_publishes() {
        let mut sink = test_sink(1);
        sink.finish().unwrap();
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Completed(completion_report(1)),
                sink,
                None,
            ))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            None,
            std::sync::Arc::from("p := [upos=VERB]."),
            CancelReason::Superseded,
        );
        assert!(matches!(
            resolution.event,
            CoordinatorEvent::Completed { .. }
        ));
    }

    #[test]
    fn a_sentence_count_disagreement_fails_publication() {
        let mut sink = test_sink(1);
        // Finalize first. Without this the `finalized_sections.is_none()` guard
        // would fail the scan for the wrong reason, and deleting the
        // sentence-count guard would leave this test green.
        sink.finish().unwrap();
        assert!(sink.finalized_sections().is_some());
        // The sink saw one sentence; the report claims two.
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Completed(completion_report(2)),
                sink,
                None,
            ))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            None,
            std::sync::Arc::from("p := [upos=VERB]."),
            CancelReason::Superseded,
        );
        assert!(
            matches!(resolution.event, CoordinatorEvent::Failed { .. }),
            "the gate holds without expected_sentence_count"
        );
    }

    #[test]
    fn the_gate_holds_when_sections_are_unavailable() {
        let mut sink = test_sink_without_sections(1);
        sink.finish().unwrap();
        assert!(sink.finalized_sections().is_some());
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Completed(completion_report(7)),
                sink,
                None,
            ))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            None,
            std::sync::Arc::from("p := [upos=VERB]."),
            CancelReason::Superseded,
        );
        assert!(matches!(resolution.event, CoordinatorEvent::Failed { .. }));
    }

    #[test]
    fn an_unfinalized_sink_never_publishes() {
        // The lifecycle guard in its own test, so it is not doing the
        // sentence-count guard's work in the tests above.
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Completed(completion_report(1)),
                test_sink(1),
                None,
            ))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            None,
            std::sync::Arc::from("p := [upos=VERB]."),
            CancelReason::Superseded,
        );
        assert!(matches!(resolution.event, CoordinatorEvent::Failed { .. }));
    }

    /// Sections reach the published snapshot, so the panel reads exact counts
    /// rather than recomputing them from the retained refs.
    #[test]
    fn a_published_snapshot_carries_its_section_tally() {
        let mut sink = test_sink(2);
        sink.finish().unwrap();
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Completed(completion_report(2)),
                sink,
                None,
            ))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            None,
            std::sync::Arc::from("p := [upos=VERB]."),
            CancelReason::Superseded,
        );
        let CoordinatorEvent::Completed { snapshot, .. } = resolution.event else {
            panic!("expected Completed");
        };
        assert_eq!(snapshot.observed_sentences, 2);
        let SectionAvailability::Available(tally) = &snapshot.sections else {
            panic!("an empty vocabulary is admitted");
        };
        // One slot, `None`, holding both published sentences.
        assert_eq!(tally.slots().len(), 1);
        assert_eq!(tally.universe(0), 2);
    }

    fn run_full_scan_for_test(ready: &ReadyCorpus, source: &str) -> (RunOutcome, SnapshotSink) {
        let output = crate::patterns::compile_web_pattern(source).unwrap();
        let patterns = crate::pattern_catalog::pattern_metadata_pairs(&output.matcher);
        let mut sink = SnapshotSink::new(10, patterns, no_sections()).unwrap();
        let schema = ready.artifact.token_schema().unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let execution_source = ready.artifact.bound_sentence_source(&projection).unwrap();
        let mut progress = |_: ExecutionProgress, _: &SnapshotSink| {};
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
            DEFAULT_BATCH_SIZE,
            &CancellationFlag::new(),
            &mut sink,
            &mut progress,
            &mut observer,
            PolicySelection::Apply,
            &SentenceAdmission::All,
        )
        .unwrap();
        (outcome, sink)
    }

    #[test]
    fn workbench_projection_matches_full_source_including_policy_stats() {
        let sentence = vec![
            TokenInfo::default()
                .with_orth("x")
                .with_norm("normalized-x"),
        ];
        let (_dir, ready) = crate::corpus_runtime::test_ready_corpus(vec![sentence]);
        let source = "key: [$item.norm]\npattern p := (?<item> [text=x]).";

        let (progress_tx, _rx) = watch::channel(None::<ScanProgress>);
        let projected = run_scan_blocking(
            &ready,
            crate::patterns::compile_web_pattern(source).unwrap(),
            10,
            no_sections(),
            &CancellationFlag::new(),
            progress_tx,
        )
        .unwrap();
        let full = run_full_scan_for_test(&ready, source);

        // RunOutcome equality includes policy_stats.records_unkeyed. Do not narrow
        // this comparison: it makes the policy-only Norm demand observable.
        assert_eq!(projected.0, full.0);
        assert_eq!(projected.1.refs(), full.1.refs());
        assert_eq!(projected.1.patterns(), full.1.patterns());
        assert_eq!(projected.1.capture_catalog(), full.1.capture_catalog());
        let RunOutcome::Completed(report) = projected.0 else {
            panic!("fixture must complete");
        };
        assert_eq!(report.policy_stats.records_unkeyed, 0);
    }

    /// Compilation moved out of the blocking scan and into `prepare_scan`,
    /// because admission needs the pattern count before a producer may start.
    /// The user-facing mapping is unchanged and is asserted where it now lives.
    #[tokio::test(flavor = "multi_thread")]
    async fn prepare_scan_maps_a_compile_error_to_a_compile_failure() {
        let (_dir, ready) = tiny_ready_corpus(1);
        let registry = CoordinatorRegistry::new(10);
        let permit = Arc::new(registry.acquire_scan_permit().await);
        let Prepared::Failed(failure) = prepare_scan(
            &registry,
            permit,
            &ready,
            &RevisionRequest {
                source: "broken := [text~/x/.".into(),
                ..Default::default()
            },
        )
        .await
        else {
            panic!("a syntactically invalid catalog cannot be prepared");
        };
        assert_eq!(failure.category, ErrorCategory::Compile);
    }

    /// A corpus with no section labels is admitted — an empty vocabulary always
    /// fits — so the sweep runs and the producer is started and joins.
    #[tokio::test(flavor = "multi_thread")]
    async fn prepare_scan_admits_a_corpus_without_sections() {
        let (_dir, ready) = tiny_ready_corpus(1);
        let registry = CoordinatorRegistry::new(10);
        let permit = Arc::new(registry.acquire_scan_permit().await);
        let Prepared::Ready {
            producer, sections, ..
        } = prepare_scan(
            &registry,
            permit,
            &ready,
            &RevisionRequest {
                source: "p := [].".into(),
                ..Default::default()
            },
        )
        .await
        else {
            panic!("a valid catalog over a readable corpus prepares");
        };
        assert!(matches!(sections, SectionScanState::Building(_)));
        drop(sections);
        producer
            .expect("an admitted vocabulary starts a producer")
            .await
            .expect("the producer exits once its receiver is dropped");
    }

    fn match_with_capture(pattern: &str, capture_name: &str) -> lingrep_core::fsm::Match {
        use compact_str::CompactString;
        lingrep_core::fsm::Match {
            witnesses: Box::default(),
            pattern: CompactString::from(pattern),
            start: 0,
            end: 1,
            captures: vec![lingrep_core::fsm::Capture {
                name: CompactString::from(capture_name),
                path: CompactString::from(capture_name),
                start: 0,
                end: 1,
            }]
            .into_boxed_slice(),
            graph_bindings: Box::default(),
            interpretations: Box::default(),
            lexical: None,
        }
    }

    fn completed_sink(sentences: u64) -> SnapshotSink {
        let mut sink =
            SnapshotSink::new(5, vec![("p".to_string(), Box::default())], no_sections()).unwrap();
        for ordinal in 0..sentences {
            let matches: &[lingrep_core::fsm::Match] = if ordinal == 0 {
                &[match_with_capture("p", "grp")]
            } else {
                &[]
            };
            sink.push(&test_location(ordinal), &(&[] as &[TokenInfo]), matches)
                .unwrap();
        }
        sink.finish().expect("the fixture stream ends cleanly");
        sink
    }

    fn report(sentences: u64) -> lingrep_core::execution::ExecutionReport {
        lingrep_core::execution::ExecutionReport {
            counts: lingrep_core::execution::ExecutionProgress {
                sentences_admitted: sentences,
                sentences_matched: sentences,
                tokens_scanned: sentences,
                matches_found: sentences,
                records_emitted: sentences,
            },
            policy_stats: lingrep_core::fsm::PolicyStats::default(),
            program_stats: lingrep_core::fsm::ProgramStats::default(),
            trace: None,
            out_of_set_labels: Vec::new(),
            span_kinds_observed: Vec::new(),
        }
    }

    #[test]
    fn resolve_scan_maps_a_matching_completion_to_a_snapshot() {
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Completed(report(3)),
                completed_sink(3),
                None,
            ))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            Some(3),
            std::sync::Arc::from(""),
            CancelReason::Superseded,
        );
        match resolution.event {
            CoordinatorEvent::Completed { snapshot, .. } => {
                assert_eq!(snapshot.revision, RevisionId(1));
                assert_eq!(snapshot.patterns[0].name, "p");
            }
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    #[test]
    fn resolve_scan_completed_carries_source_into_snapshot() {
        let revision = RevisionId(1);
        let identity = crate::corpus_runtime::CorpusIdentity::new("fixture");
        let sink = completed_sink(0);
        let source: std::sync::Arc<str> = std::sync::Arc::from("p := [upos=VERB].");
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Completed(lingrep_core::execution::ExecutionReport::default()),
                sink,
                None,
            ))),
            revision,
            identity,
            None,
            std::sync::Arc::clone(&source),
            CancelReason::Superseded,
        );
        match resolution.event {
            CoordinatorEvent::Completed { snapshot, .. } => {
                assert_eq!(&*snapshot.source, "p := [upos=VERB].");
            }
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_small_server_can_open_an_index_and_sort_it() {
        let mut registry = CoordinatorRegistry::new(5);
        let budget = Arc::new(TempBudget::new(1 << 20));
        Arc::get_mut(&mut registry.inner).unwrap().index_budget = Arc::clone(&budget);
        let reservation = registry.reserve_index_storage().await.unwrap();
        let index = tokio::task::spawn_blocking(move || {
            crate::result_index::ResultIndexWriter::open(Arc::from([]), reservation)
                .unwrap()
                .finish()
                .unwrap()
        })
        .await
        .unwrap();
        let sort = registry.reserve_index_storage().await.unwrap();
        assert!(matches!(
            registry.reserve_index_bytes((1 << 20) + 1).await,
            Err(ResultIndexError::BudgetExceeded)
        ));
        assert!(budget.used_bytes() <= 1 << 20);
        drop((sort, index));
        assert_eq!(budget.used_bytes(), 0);
    }

    #[tokio::test]
    async fn index_storage_expires_idle_results_but_preserves_active_exports() {
        let mut registry = CoordinatorRegistry::new(5);
        let budget = Arc::new(TempBudget::new(2 * DISK_BUDGET));
        Arc::get_mut(&mut registry.inner).unwrap().index_budget = Arc::clone(&budget);

        let id = WorkbenchId::new("indexed");
        let revision = RevisionId(1);
        let entry = registry.admit(&id, &test_slot()).await.unwrap();
        let reservation = budget.try_reserve(DISK_BUDGET).unwrap();
        let index = tokio::task::spawn_blocking(move || {
            crate::result_index::ResultIndexWriter::open(Arc::from([]), reservation.into())
                .unwrap()
                .finish()
                .unwrap()
        })
        .await
        .unwrap();

        for order in [ConcordanceOrder::Left, ConcordanceOrder::Right] {
            let scope = SortScope {
                filter: String::new(),
                pattern: PatternKey::new(0).unwrap(),
                document: None,
                order,
            };
            let mut sort =
                SortedIndex::open(scope, budget.try_reserve(DISK_BUDGET).unwrap().into())
                    .await
                    .unwrap();
            sort.finish().await.unwrap();
            index.sorted.lock().await.push_back(sort);
        }
        let mut other_index = registry.reserve_index_storage().await.unwrap();
        other_index
            .space
            .try_grow(budget.snapshot().headroom_bytes())
            .unwrap();

        let mut published = Arc::try_unwrap(snapshot(&id, revision)).unwrap();
        published.result_index = Some(index);
        let mut state = entry.state.lock().await;
        assert!(state.coordinator.accept(
            revision,
            Arc::from("p := []."),
            CacheReadinessView::Ready,
            Default::default()
        ));
        assert!(
            entry.transition(&mut state.coordinator, None, |coordinator| {
                coordinator.apply_terminal(CoordinatorEvent::Completed {
                    revision,
                    snapshot: Arc::new(published),
                })
            })
        );
        drop(state);
        drop(entry);

        let reading = registry.displayed_snapshot(&id, revision).await.unwrap();
        assert!(matches!(
            registry.reserve_index_storage().await,
            Err(ResultIndexError::ServerBudgetExceeded)
        ));
        let needed = 2 * DISK_BUDGET;
        other_index.grow_to(needed).await;
        assert!(other_index.space.held_bytes() < needed);
        assert!(registry.snapshot(&id).await.is_some());
        drop(reading);
        other_index.grow_to(needed).await;
        assert_eq!(other_index.space.held_bytes(), needed);
        assert!(registry.snapshot(&id).await.is_none());
        assert_eq!(budget.used_bytes(), needed);
    }

    #[test]
    fn resolve_scan_rejects_a_mismatched_sentence_count() {
        let resolution = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Completed(report(2)),
                completed_sink(2),
                None,
            ))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            Some(99),
            std::sync::Arc::from(""),
            CancelReason::Superseded,
        );
        assert_eq!(
            resolution.event,
            CoordinatorEvent::Failed {
                revision: RevisionId(1),
                failure: integrity_failure(),
            }
        );
    }

    #[test]
    fn resolve_scan_discards_cancelled_sink_and_retains_published_progress() {
        let cancelled = resolve_scan(
            ScanTaskResult::Finished(Ok((
                RunOutcome::Cancelled(report(2)),
                completed_sink(2),
                None,
            ))),
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            None,
            std::sync::Arc::from(""),
            CancelReason::Abandoned,
        );
        assert_eq!(
            cancelled.event,
            CoordinatorEvent::Cancelled {
                revision: RevisionId(1),
                reason: CancelReason::Abandoned,
            }
        );
        assert_eq!(
            cancelled.progress,
            ExecutionProgress {
                sentences_admitted: 2,
                sentences_matched: 2,
                tokens_scanned: 2,
                matches_found: 2,
                records_emitted: 2,
            }
        );
    }

    #[test]
    fn resolve_scan_maps_panic_to_failure() {
        let panicked = resolve_scan(
            ScanTaskResult::Panicked,
            RevisionId(1),
            crate::corpus_runtime::CorpusIdentity::new("fixture"),
            None,
            std::sync::Arc::from(""),
            CancelReason::Superseded,
        );
        assert_eq!(
            panicked.event,
            CoordinatorEvent::Failed {
                revision: RevisionId(1),
                failure: execution_failure(),
            }
        );
    }

    fn snapshot(workbench: &WorkbenchId, revision: RevisionId) -> Arc<CompletedSnapshot> {
        let pattern_key = PatternKey::new(0).unwrap();
        Arc::new(CompletedSnapshot {
            policy_drops: None,
            definition_coverage: None,
            named_groups: Default::default(),
            run_options: Default::default(),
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
            revision,
            corpus_identity: crate::corpus_runtime::CorpusIdentity::new(format!(
                "test-corpus:{}",
                workbench.as_str()
            )),
            source: std::sync::Arc::from(""),
            patterns: vec![PatternDescriptor {
                key: pattern_key,
                name: "test".into(),
                exact_total: 2,
                metadata_conflicts: Box::default(),
                metadata: Box::default(),
                origin: PatternOrigin::Authored { chained_total: 0 },
            }]
            .into_boxed_slice(),
            match_refs: vec![
                MatchRef {
                    basic_dependency: None,
                    sentence_index: 0,
                    span: 0..1,
                    pattern_key,
                    captures: Box::default(),
                    graph_bindings: Box::default(),
                    interpretations: Box::default(),
                    lexical: None,
                    in_chain: false,
                },
                MatchRef {
                    basic_dependency: None,
                    sentence_index: 1,
                    span: 0..1,
                    pattern_key,
                    captures: Box::default(),
                    graph_bindings: Box::default(),
                    interpretations: Box::default(),
                    lexical: None,
                    in_chain: false,
                },
            ]
            .into_boxed_slice(),
            result_index: None,
            capture_catalog: Box::default(),
            oversized_omissions: None,
            unavailable_attributes: None,
            vectors_binding: None,
        })
    }

    #[tokio::test]
    async fn registry_retains_one_latest_bounded_snapshot_per_tab() {
        let slot = test_slot();
        let registry = CoordinatorRegistry::new(2);
        let tab_count = 5;

        for tab in 0..tab_count {
            let workbench = WorkbenchId::new(format!("tab-{tab}"));
            let entry = registry.entry(&workbench, &slot).await;
            let revision_count = if tab == 0 { 20 } else { 1 };
            for number in 1..=revision_count {
                let revision = RevisionId(number);
                let mut state = entry.state.lock().await;
                assert!(state.coordinator.accept(
                    revision,
                    "pattern test := [upos=NOUN].".into(),
                    CacheReadinessView::Ready,
                    Default::default()
                ));
                assert!(
                    state
                        .coordinator
                        .apply_terminal(CoordinatorEvent::Completed {
                            revision,
                            snapshot: snapshot(&workbench, revision),
                        })
                );
            }
        }

        let entries = registry
            .inner
            .entries
            .lock()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut retained_refs = 0;
        for entry in &entries {
            retained_refs += entry
                .state
                .lock()
                .await
                .coordinator
                .displayed_snapshot()
                .map_or(0, |snapshot| snapshot.match_refs.len());
        }

        eprintln!(
            "registry entries={}, retained_refs={retained_refs}",
            entries.len()
        );
        assert_eq!(entries.len(), tab_count);
        assert_eq!(retained_refs, tab_count * 2);
    }

    #[tokio::test]
    async fn progress_of_a_superseded_scan_is_not_published() {
        let registry = CoordinatorRegistry::new(4);
        let workbench = WorkbenchId::new("superseded-progress");
        let entry = registry.entry(&workbench, &test_slot()).await;
        {
            let mut state = entry.state.lock().await;
            for revision in [1, 2] {
                assert!(entry.transition(
                    &mut state.coordinator,
                    Some(ExecutionProgress::default()),
                    |coordinator| coordinator.accept(
                        RevisionId(revision),
                        "p := [].".into(),
                        CacheReadinessView::Ready,
                        Default::default()
                    )
                ));
            }
        }
        let (progress_tx, progress_rx) = watch::channel(None::<ScanProgress>);
        let forward = tokio::spawn(forward_progress(
            Arc::clone(&entry),
            RevisionId(1),
            CorpusIdentity::new("fixture"),
            progress_rx,
        ));

        progress_tx.send_replace(Some(ScanProgress {
            progress: ExecutionProgress {
                sentences_admitted: 7,
                ..ExecutionProgress::default()
            },
            rows: Arc::from([]),
            preview: Arc::from([]),
            examples: Default::default(),
            capture_catalog: Arc::from([]),
            publication_attributes: Arc::from([]),
        }));
        drop(progress_tx);
        forward.await.unwrap();

        let view = entry.view_tx.borrow().clone();
        assert_eq!(view.live_summary, None);
        assert_eq!(view.progress, ExecutionProgress::default());
    }

    #[derive(Debug, PartialEq, Eq)]
    struct PublishedView {
        revision: Option<u64>,
        phase: Option<AttemptPhase>,
        sentences_admitted: u64,
        live: bool,
    }

    fn published(view: &CoordinatorView) -> PublishedView {
        let attempt = view.state.current_attempt();
        PublishedView {
            revision: attempt.map(|attempt| attempt.revision.0),
            phase: attempt.map(|attempt| attempt.phase.clone()),
            sentences_admitted: view.progress.sentences_admitted,
            live: view.live_summary.is_some(),
        }
    }

    fn view_of(
        revision: u64,
        phase: AttemptPhase,
        sentences_admitted: u64,
        live: bool,
    ) -> PublishedView {
        PublishedView {
            revision: Some(revision),
            phase: Some(phase),
            sentences_admitted,
            live,
        }
    }

    async fn accept_waiting(
        registry: &CoordinatorRegistry,
        workbench: &WorkbenchId,
        slot: &CorpusSlot,
    ) -> RevisionId {
        registry
            .accept_revision(
                workbench.clone(),
                slot,
                RevisionRequest {
                    source: "p := [].".into(),
                    ..RevisionRequest::default()
                },
            )
            .await
            .unwrap()
    }

    async fn publish_live_progress(entry: &Entry, revision: RevisionId, sentences_admitted: u64) {
        let state = entry.state.lock().await;
        entry.publish_live(
            &state.coordinator,
            ExecutionProgress {
                sentences_admitted,
                ..ExecutionProgress::default()
            },
            LiveSummary {
                revision,
                corpus_identity: CorpusIdentity::new("fixture"),
                rows: Arc::from([]),
                preview: Arc::from([]),
                examples: Default::default(),
                capture_catalog: Arc::from([]),
                publication_attributes: Arc::from([]),
            },
        );
    }

    #[tokio::test]
    async fn supersede_then_user_cancel_publishes_each_transition() {
        let registry = CoordinatorRegistry::new(4);
        let workbench = WorkbenchId::new("supersede");
        let slot = test_slot();
        let entry = registry.entry(&workbench, &slot).await;
        let mut receiver = registry.subscribe(&workbench).await.unwrap();
        let mut sequence = Vec::new();

        let first = accept_waiting(&registry, &workbench, &slot).await;
        sequence.push(published(&receiver.borrow_and_update()));
        publish_live_progress(&entry, first, 3).await;
        sequence.push(published(&receiver.borrow_and_update()));
        let second = accept_waiting(&registry, &workbench, &slot).await;
        sequence.push(published(&receiver.borrow_and_update()));
        publish_live_progress(&entry, second, 5).await;
        sequence.push(published(&receiver.borrow_and_update()));
        assert!(registry.cancel(&workbench, second).await.unwrap());
        sequence.push(published(&receiver.borrow_and_update()));
        tokio::task::yield_now().await;

        assert_eq!(
            sequence,
            [
                view_of(1, AttemptPhase::WaitingForCorpus, 0, false),
                view_of(1, AttemptPhase::WaitingForCorpus, 3, true),
                view_of(2, AttemptPhase::WaitingForCorpus, 0, false),
                view_of(2, AttemptPhase::WaitingForCorpus, 5, true),
                view_of(2, AttemptPhase::Cancelled(CancelReason::User), 5, true),
            ]
        );
        assert!(!receiver.has_changed().unwrap());
        assert!(entry.state.lock().await.task.is_none());
    }

    #[tokio::test]
    async fn shutdown_publishes_a_shutdown_cancellation_with_the_last_progress() {
        let registry = CoordinatorRegistry::new(4);
        let workbench = WorkbenchId::new("shutdown");
        let slot = test_slot();
        let entry = registry.entry(&workbench, &slot).await;
        let mut receiver = registry.subscribe(&workbench).await.unwrap();

        let revision = accept_waiting(&registry, &workbench, &slot).await;
        publish_live_progress(&entry, revision, 4).await;
        receiver.borrow_and_update();
        registry.shutdown().await;

        assert!(receiver.has_changed().unwrap());
        assert_eq!(
            published(&receiver.borrow_and_update()),
            view_of(1, AttemptPhase::Cancelled(CancelReason::Shutdown), 4, false)
        );
        let state = entry.state.lock().await;
        assert!(state.task.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn an_abandoned_waiting_revision_publishes_an_abandoned_cancellation() {
        let registry = CoordinatorRegistry::new(4);
        let workbench = WorkbenchId::new("abandoned");
        let slot = test_slot();
        let entry = registry.entry(&workbench, &slot).await;

        accept_waiting(&registry, &workbench, &slot).await;
        assert_eq!(
            published(&entry.view_tx.borrow()),
            view_of(1, AttemptPhase::WaitingForCorpus, 0, false)
        );
        tokio::time::sleep(ABANDONED_SCAN_GRACE + Duration::from_secs(1)).await;

        assert_eq!(
            published(&entry.view_tx.borrow()),
            view_of(
                1,
                AttemptPhase::Cancelled(CancelReason::Abandoned),
                0,
                false
            )
        );
    }

    #[test]
    fn scan_concurrency_defaults_to_one_and_is_configurable() {
        let default_registry = CoordinatorRegistry::new(2);
        assert_eq!(default_registry.available_scan_permits(), 1);

        let configured = CoordinatorRegistry::with_scan_concurrency(
            2,
            NonZeroUsize::new(8).unwrap(),
            NonZeroUsize::new(3).unwrap(),
        );
        assert_eq!(configured.available_scan_permits(), 3);
    }

    #[test]
    fn waiting_revision_advances_queued_then_running_then_sticks_terminal() {
        let workbench = WorkbenchId::new("wb");
        let mut state = RevisionCoordinatorState::default();
        let revision = RevisionId(1);

        // Corpus still building → the attempt starts as WaitingForCorpus.
        assert!(state.accept(
            revision,
            "p := [upos=NOUN].".into(),
            CacheReadinessView::Building,
            Default::default()
        ));
        assert_eq!(
            state.current_attempt().unwrap().phase,
            AttemptPhase::WaitingForCorpus
        );

        // Scheduler order: WaitingForCorpus -> Queued -> Running.
        assert!(state.mark_queued(revision));
        assert_eq!(state.current_attempt().unwrap().phase, AttemptPhase::Queued);
        assert!(state.mark_running(revision));
        assert_eq!(
            state.current_attempt().unwrap().phase,
            AttemptPhase::Running
        );

        let snapshot = snapshot(&workbench, revision);
        assert!(state.apply_terminal(CoordinatorEvent::Completed { revision, snapshot }));
        assert_eq!(
            state.current_attempt().unwrap().phase,
            AttemptPhase::Completed
        );
        assert!(state.displayed_snapshot().is_some());
        assert!(!state.apply_terminal(CoordinatorEvent::Cancelled {
            revision,
            reason: CancelReason::User,
        }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_accept_revision_never_aborts_the_newest_revision() {
        let (dir, _ready) = tiny_ready_corpus(1);
        let context = Arc::new(crate::server_context::ServerContext::new("/tmp/dict").unwrap());
        let runtime = Arc::new(
            CorpusRuntime::open(dir.path().join("unit.lingcorpus"), context)
                .await
                .unwrap(),
        );
        let slot = Arc::new(CorpusSlot::new(
            CorpusName::default_key(),
            runtime,
            "unit".into(),
        ));
        let registry = CoordinatorRegistry::new(4);
        let workbench = WorkbenchId::new("concurrent-accept");

        let entry = registry.entry(&workbench, &slot).await;
        let mut rx = registry.subscribe(&workbench).await.unwrap();

        let workers = 8usize;
        for round in 0..40 {
            let scan_permit = registry.acquire_scan_permit().await;
            let state_gate = entry.state.lock().await;
            let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut joins = Vec::with_capacity(workers);
            for _ in 0..workers {
                let registry = registry.clone();
                let workbench = workbench.clone();
                let slot = Arc::clone(&slot);
                let started = Arc::clone(&started);
                joins.push(tokio::spawn(async move {
                    started.fetch_add(1, Ordering::Relaxed);
                    registry
                        .accept_revision(
                            workbench,
                            &slot,
                            RevisionRequest {
                                source: "verb := [upos=VERB].".into(),
                                ..RevisionRequest::default()
                            },
                        )
                        .await
                        .unwrap()
                }));
            }
            while started.load(Ordering::Relaxed) < workers {
                tokio::task::yield_now().await;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
            drop(state_gate);

            let mut latest = RevisionId(0);
            for join in joins {
                let revision = join.await.unwrap();
                if revision > latest {
                    latest = revision;
                }
            }
            drop(scan_permit);

            let view = tokio::time::timeout(Duration::from_secs(2), async {
                rx.wait_for(|view| {
                    view.state.current_attempt().is_some_and(|attempt| {
                        attempt.revision == latest && attempt.phase == AttemptPhase::Completed
                    })
                })
                .await
                .unwrap()
                .clone()
            })
            .await
            .unwrap_or_else(|_| {
                let view = rx.borrow().clone();
                panic!(
                    "round {round}: newest revision {latest:?} never completed (current attempt: {:?})",
                    view.state.current_attempt()
                );
            });
            assert_eq!(
                view.state.displayed_snapshot().map(|s| s.revision),
                Some(latest)
            );
        }
    }
}
