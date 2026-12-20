use std::path::Path;
use std::sync::Arc;

use lingrep_corpus::{CorpusArtifact, CorpusError, MAX_SECTION_LABELS, ProvenanceView};

pub use lingrep_corpus::SectionCoverage;

use crate::corpus_runtime::{CacheReadiness, CorpusIdentity};
use crate::corpus_set::CorpusSlot;
use crate::state::RequestStore;
use crate::templates::format_count;

/// Fallback display label when no corpus slot can be resolved.
pub(crate) const UNNAMED_CORPUS: &str = "corpus";

/// Formats `n` as a compact count (`k`/`M`) using integer rounding, promoting
/// across unit boundaries (`999_950` -> `"1M"`).
pub fn format_abbrev(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    let n = u128::from(n);
    let (mut unit, mut suffix) = if n < 1_000_000 {
        (1_000u128, 'k')
    } else {
        (1_000_000u128, 'M')
    };
    let mut tenths = (n * 10 + unit / 2) / unit;
    if suffix == 'k' && tenths >= 10_000 {
        unit = 1_000_000;
        suffix = 'M';
        tenths = (n * 10 + unit / 2) / unit;
    }
    let int = tenths / 10;
    let frac = tenths % 10;
    if frac == 0 {
        format!("{int}{suffix}")
    } else {
        format!("{int}.{frac}{suffix}")
    }
}

/// Returns the first 12 hex characters of the BLAKE3 hash of `identity`.
pub fn identity_digest(identity: &CorpusIdentity) -> String {
    let full = blake3::hash(identity.as_str().as_bytes())
        .to_hex()
        .to_string();
    #[expect(
        clippy::string_slice,
        reason = "BLAKE3 hex is 64 ASCII chars, so `[..12]` is ASCII-aligned"
    )]
    full[..12].to_string()
}

/// Section label and abbreviated sentence count for template rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionRow {
    pub label: String,
    pub count_label: String,
}

/// Raw count paired with its formatted display label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedCount {
    raw: u64,
    label: String,
}

impl FormattedCount {
    #[must_use]
    pub fn new(raw: u64) -> Self {
        Self {
            raw,
            label: format_count(raw),
        }
    }

    #[must_use]
    pub fn raw(&self) -> u64 {
        self.raw
    }

    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }
}

/// Status note rendered below the corpus context panel, paired with its i18n
/// key and optional JSON interpolation arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextNote {
    pub text: String,
    pub key: &'static str,
    pub args: Option<String>,
}

/// Rendering state for [`CorpusContextView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorpusContextState {
    /// Ready with provenance and section aggregates.
    Ready {
        identity_digest: String,
        sentences: FormattedCount,
        documents: FormattedCount,
        /// All corpus sections in coverage order (untruncated).
        sections: Vec<SectionRow>,
    },
    /// Ready with provenance, but aggregate composition failed.
    DetailsUnavailable {
        identity_digest: String,
        sentences: FormattedCount,
    },
    /// Ready with sentence count only.
    SentenceOnly {
        identity_digest: String,
        sentences: FormattedCount,
    },
    /// Corpus is preparing; client polls until ready or failed.
    Preparing { lines_processed: Option<u64> },
    /// Corpus preparation failed (terminal; no polling).
    Failed,
}

/// Precomputed, template-ready corpus context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusContextView {
    pub name: String,
    /// Protocol key of the corpus described by this panel, or empty when no slot resolved.
    ///
    /// Carried back by polling and search requests to retain the selected corpus.
    pub corpus_key: String,
    /// Token attribute keys available in the corpus for editor completion; empty until ready.
    pub token_keys: Vec<String>,
    pub state: CorpusContextState,
}

impl CorpusContextView {
    pub fn has_annotations(&self) -> bool {
        crate::conllu_fields::RAW
            .iter()
            .all(|k| self.token_keys.iter().any(|name| name == k.as_str()))
    }

    fn new(name: String, state: CorpusContextState) -> Self {
        Self {
            name,
            corpus_key: String::new(),
            token_keys: Vec::new(),
            state,
        }
    }

    /// Builds a ready view with provenance and section aggregates.
    pub fn ready(
        name: String,
        digest: String,
        sentence_count: u64,
        document_count: u64,
        sections: Vec<SectionCoverage>,
    ) -> Self {
        let rows: Vec<SectionRow> = sections
            .into_iter()
            .map(|s| SectionRow {
                label: s.label,
                count_label: format_abbrev(s.coverage),
            })
            .collect();
        Self::new(
            name,
            CorpusContextState::Ready {
                identity_digest: digest,
                sentences: FormattedCount::new(sentence_count),
                documents: FormattedCount::new(document_count),
                sections: rows,
            },
        )
    }

    pub fn details_unavailable(name: String, digest: String, sentence_count: u64) -> Self {
        Self::new(
            name,
            CorpusContextState::DetailsUnavailable {
                identity_digest: digest,
                sentences: FormattedCount::new(sentence_count),
            },
        )
    }

    pub fn sentence_only(name: String, digest: String, sentence_count: u64) -> Self {
        Self::new(
            name,
            CorpusContextState::SentenceOnly {
                identity_digest: digest,
                sentences: FormattedCount::new(sentence_count),
            },
        )
    }

    /// Shows preparation progress, including a record count when the runtime supplies one.
    pub fn preparing(name: String, lines_processed: Option<u64>) -> Self {
        Self::new(name, CorpusContextState::Preparing { lines_processed })
    }

    pub fn failed(name: String) -> Self {
        Self::new(name, CorpusContextState::Failed)
    }

    #[must_use]
    pub fn identity_digest(&self) -> Option<&str> {
        match &self.state {
            CorpusContextState::Ready {
                identity_digest, ..
            }
            | CorpusContextState::DetailsUnavailable {
                identity_digest, ..
            }
            | CorpusContextState::SentenceOnly {
                identity_digest, ..
            } => Some(identity_digest),
            CorpusContextState::Preparing { .. } | CorpusContextState::Failed => None,
        }
    }

    #[must_use]
    pub fn is_polling(&self) -> bool {
        matches!(self.state, CorpusContextState::Preparing { .. })
    }

    #[must_use]
    pub fn sentence_count(&self) -> Option<u64> {
        match &self.state {
            CorpusContextState::Ready { sentences, .. }
            | CorpusContextState::DetailsUnavailable { sentences, .. }
            | CorpusContextState::SentenceOnly { sentences, .. } => Some(sentences.raw()),
            CorpusContextState::Preparing { .. } | CorpusContextState::Failed => None,
        }
    }

    #[must_use]
    pub fn sentence_count_label(&self) -> Option<&str> {
        match &self.state {
            CorpusContextState::Ready { sentences, .. }
            | CorpusContextState::DetailsUnavailable { sentences, .. }
            | CorpusContextState::SentenceOnly { sentences, .. } => Some(sentences.label()),
            CorpusContextState::Preparing { .. } | CorpusContextState::Failed => None,
        }
    }

    #[must_use]
    pub fn document_count(&self) -> Option<u64> {
        match &self.state {
            CorpusContextState::Ready { documents, .. } => Some(documents.raw()),
            CorpusContextState::DetailsUnavailable { .. }
            | CorpusContextState::SentenceOnly { .. }
            | CorpusContextState::Preparing { .. }
            | CorpusContextState::Failed => None,
        }
    }

    #[must_use]
    pub fn document_count_label(&self) -> Option<&str> {
        match &self.state {
            CorpusContextState::Ready { documents, .. } => Some(documents.label()),
            CorpusContextState::DetailsUnavailable { .. }
            | CorpusContextState::SentenceOnly { .. }
            | CorpusContextState::Preparing { .. }
            | CorpusContextState::Failed => None,
        }
    }

    #[must_use]
    pub fn sections(&self) -> &[SectionRow] {
        match &self.state {
            CorpusContextState::Ready { sections, .. } => sections,
            CorpusContextState::DetailsUnavailable { .. }
            | CorpusContextState::SentenceOnly { .. }
            | CorpusContextState::Preparing { .. }
            | CorpusContextState::Failed => &[],
        }
    }

    #[must_use]
    pub fn note(&self) -> Option<ContextNote> {
        match self.state {
            CorpusContextState::Ready { .. } | CorpusContextState::SentenceOnly { .. } => None,
            CorpusContextState::DetailsUnavailable { .. } => Some(ContextNote {
                text: "Corpus details unavailable.".into(),
                key: "corpus.details_unavailable",
                args: None,
            }),
            CorpusContextState::Preparing { lines_processed } => {
                let (text, args) = match lines_processed {
                    Some(processed) => (
                        format!(
                            "Corpus is preparing… {} records read",
                            format_count(processed)
                        ),
                        Some(format!("{{\"n\": {processed}}}")),
                    ),
                    None => ("Corpus is preparing…".into(), None),
                };
                Some(ContextNote {
                    text,
                    key: "corpus.preparing",
                    args,
                })
            }
            CorpusContextState::Failed => Some(ContextNote {
                text: "Corpus unavailable.".into(),
                key: "corpus.unavailable",
                args: None,
            }),
        }
    }
}

pub(crate) type Memo<K, V> = Arc<tokio::sync::Mutex<Option<(K, V)>>>;

/// Caches successful computations by keys compared with `same`; a different key
/// replaces the entry, and concurrent callers share one computation.
/// Once started, a computation finishes even if its caller is dropped;
/// dropping the caller before it starts skips the computation.
pub(crate) async fn detached_memo<K, V, F, Fut>(
    cache: &Memo<K, V>,
    key: K,
    same: fn(&K, &K) -> bool,
    compute: F,
) -> Result<V, CorpusError>
where
    K: Send + 'static,
    V: Clone + Send + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<V, CorpusError>> + Send,
{
    if let Some((cached, value)) = cache.lock().await.as_ref()
        && same(cached, &key)
    {
        return Ok(value.clone());
    }
    let cache = Arc::clone(cache);
    let waiting = Arc::new(());
    let caller = Arc::downgrade(&waiting);
    let computation = tokio::spawn(async move {
        let mut guard = cache.lock().await;
        if let Some((cached, value)) = guard.as_ref()
            && same(cached, &key)
        {
            return Ok(value.clone());
        }
        if caller.strong_count() == 0 {
            return Err(CorpusError::Io(std::io::Error::other(
                "the caller left before the computation started",
            )));
        }
        let value = compute().await?;
        *guard = Some((key, value.clone()));
        Ok(value)
    });
    let joined = computation.await;
    drop(waiting);
    match joined {
        Ok(result) => result,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => Err(CorpusError::Io(std::io::Error::other(
            "the server stopped before the computation finished",
        ))),
    }
}

/// Caches successful results by corpus identity, including after caller cancellation.
pub async fn identity_memo<F, Fut>(
    cache: &Memo<CorpusIdentity, Arc<CorpusContextView>>,
    identity: CorpusIdentity,
    compute: F,
) -> Result<Arc<CorpusContextView>, CorpusError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<Arc<CorpusContextView>, CorpusError>> + Send,
{
    detached_memo(cache, identity, |cached, wanted| cached == wanted, compute).await
}

/// Returns the file stem of `corpus_path`, or `"corpus"` if absent, so full
/// paths are not exposed in UI output.
pub(crate) fn corpus_display_name(corpus_path: &str) -> String {
    Path::new(corpus_path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "corpus".to_string())
}

/// Builds a ready [`CorpusContextView`] from shared artifact provenance.
pub async fn build_ready_view(
    name: String,
    digest: String,
    artifact: &CorpusArtifact,
    provenance: &ProvenanceView,
) -> Result<CorpusContextView, CorpusError> {
    let sections = provenance.section_coverage(MAX_SECTION_LABELS).await?;
    Ok(CorpusContextView::ready(
        name,
        digest,
        provenance.sentence_count(),
        artifact.document_count(),
        sections,
    ))
}

/// Resolves the context view for `selected` (or the default corpus when
/// `None`), starting preparation if the slot is idle and caching ready views by
/// corpus identity.
///
/// Returns [`CorpusContextView::failed`] when `selected` does not match a
/// declared corpus.
pub async fn corpus_context_view(
    store: &RequestStore,
    selected: Option<&str>,
) -> CorpusContextView {
    let Some(slot) = store.corpora.resolve(selected) else {
        return CorpusContextView::failed(UNNAMED_CORPUS.to_owned());
    };
    // Start idle slots here so polling does not remain in Preparing indefinitely;
    // idempotent once building or ready.
    slot.runtime.start_or_observe().await;
    slot_context_view(slot).await
}

/// Builds the context view for an already-resolved corpus slot without starting
/// preparation.
pub async fn slot_context_view(slot: &CorpusSlot) -> CorpusContextView {
    let token_keys = match slot.runtime.ready().await {
        Some(ready) => match ready.artifact.token_schema() {
            Ok(schema) => ready.completion_keys(&schema).await,
            Err(_) => Vec::new(),
        },
        None => Vec::new(),
    };
    CorpusContextView {
        corpus_key: slot.name.as_str().to_owned(),
        token_keys,
        ..slot_readiness_view(slot).await
    }
}

async fn slot_readiness_view(slot: &CorpusSlot) -> CorpusContextView {
    let name = slot.display_name.clone();

    let runtime = &slot.runtime;
    let Some(ready) = runtime.ready().await else {
        // Map transient Ready-without-handle and Checking/Idle states to Preparing so polling retries.
        return match *runtime.readiness().borrow() {
            CacheReadiness::Failed { .. } => CorpusContextView::failed(name),
            CacheReadiness::Building { lines_processed } => {
                CorpusContextView::preparing(name, Some(lines_processed))
            }
            _ => CorpusContextView::preparing(name, None),
        };
    };

    let digest = identity_digest(&ready.identity);

    // Use the cached provenance view rather than revalidating every sentence row on each poll.
    let provenance = match ready.provenance().await {
        Ok(provenance) => provenance,
        Err(error) => {
            tracing::warn!(%error, "corpus provenance unavailable; showing sentence count only");
            return CorpusContextView::details_unavailable(
                name,
                digest,
                ready.sentence_count().unwrap_or_default(),
            );
        }
    };
    let sentence_count = provenance.sentence_count();

    let built = identity_memo(slot.context_slot(), ready.identity.clone(), {
        let artifact = Arc::clone(&ready.artifact);
        let name = name.clone();
        let digest = digest.clone();
        move || async move {
            build_ready_view(name, digest, &artifact, &provenance)
                .await
                .map(Arc::new)
        }
    })
    .await;

    match built {
        Ok(view) => (*view).clone(),
        Err(error) => {
            tracing::warn!(%error, "corpus context aggregates failed; showing sentence count only");
            CorpusContextView::details_unavailable(name, digest, sentence_count)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus_runtime::CorpusIdentity;

    #[test]
    fn format_abbrev_pins_every_boundary() {
        assert_eq!(format_abbrev(96), "96");
        assert_eq!(format_abbrev(1_500), "1.5k");
        assert_eq!(format_abbrev(2_000), "2k");
        assert_eq!(format_abbrev(96_000), "96k");
        assert_eq!(format_abbrev(412_000), "412k");
        assert_eq!(format_abbrev(999_949), "999.9k");
        assert_eq!(format_abbrev(999_950), "1M"); // unit promotion
        assert_eq!(format_abbrev(1_240_000), "1.2M");
        assert_eq!(format_abbrev(12_000_000), "12M");
        let _ = format_abbrev(u64::MAX); // must not panic/overflow
    }

    #[test]
    fn identity_digest_is_12_hex_and_hides_the_identity() {
        let id = CorpusIdentity::new("/secret/path.jsonl:10:99|/dict:1:1");
        let d = identity_digest(&id);
        assert_eq!(d.len(), 12);
        assert!(d.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!d.contains("secret"));
    }

    #[test]
    fn ready_keeps_every_section_and_formats() {
        let sections = (0..10)
            .map(|i| SectionCoverage {
                label: format!("s{i}"),
                coverage: (10 - i) as u64 * 1000,
            })
            .collect();
        let v = CorpusContextView::ready(
            "corp".into(),
            "abc123abc123".into(),
            1_240_000,
            8_300,
            sections,
        );
        assert_eq!(v.sentence_count(), Some(1_240_000));
        assert_eq!(v.sentence_count_label(), Some("1,240,000"));
        assert_eq!(v.document_count(), Some(8_300));
        assert_eq!(v.document_count_label(), Some("8,300"));
        assert_eq!(v.sections().len(), 10);
        assert_eq!(v.sections()[0].count_label, "10k");
        assert!(v.note().is_none());
        assert!(!v.is_polling());
        assert_eq!(v.identity_digest(), Some("abc123abc123"));
    }

    #[test]
    fn ready_with_no_sections_lists_none() {
        let v = CorpusContextView::ready("corp".into(), "abc123abc123".into(), 5, 1, vec![]);
        assert!(v.sections().is_empty());
        assert_eq!(v.document_count_label(), Some("1"));
    }

    #[test]
    fn degraded_states_populate_the_right_fields() {
        let d = CorpusContextView::details_unavailable("c".into(), "abc123abc123".into(), 42);
        assert!(matches!(
            d.state,
            CorpusContextState::DetailsUnavailable { .. }
        ));
        assert_eq!(d.sentence_count_label(), Some("42"));
        assert!(d.document_count_label().is_none());
        assert!(d.sections().is_empty());
        assert_eq!(
            d.note(),
            Some(ContextNote {
                text: "Corpus details unavailable.".into(),
                key: "corpus.details_unavailable",
                args: None,
            })
        );

        let s = CorpusContextView::sentence_only("c".into(), "abc123abc123".into(), 42);
        assert!(matches!(s.state, CorpusContextState::SentenceOnly { .. }));
        assert_eq!(s.sentence_count_label(), Some("42"));
        assert!(s.document_count_label().is_none());
        assert!(s.note().is_none());

        let p = CorpusContextView::preparing("c".into(), None);
        assert!(matches!(
            p.state,
            CorpusContextState::Preparing {
                lines_processed: None
            }
        ));
        assert!(p.sentence_count_label().is_none());
        assert!(p.identity_digest().is_none());
        assert!(p.is_polling());
        assert_eq!(
            p.note(),
            Some(ContextNote {
                text: "Corpus is preparing…".into(),
                key: "corpus.preparing",
                args: None,
            })
        );

        let p = CorpusContextView::preparing("c".into(), Some(12_345));
        assert!(p.is_polling());
        assert_eq!(
            p.note(),
            Some(ContextNote {
                text: "Corpus is preparing… 12,345 records read".into(),
                key: "corpus.preparing",
                args: Some("{\"n\": 12345}".into()),
            })
        );

        let f = CorpusContextView::failed("c".into());
        assert_eq!(f.state, CorpusContextState::Failed);
        assert!(!f.is_polling());
        assert!(f.identity_digest().is_none());
        assert_eq!(
            f.note(),
            Some(ContextNote {
                text: "Corpus unavailable.".into(),
                key: "corpus.unavailable",
                args: None,
            })
        );
    }

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Mutex;

    fn view_fixture() -> CorpusContextView {
        CorpusContextView::sentence_only("c".into(), "abc123abc123".into(), 1)
    }

    #[tokio::test]
    async fn memo_runs_compute_once_per_identity_under_concurrency() {
        let cache = Arc::new(Mutex::new(None));
        let calls = Arc::new(AtomicUsize::new(0));
        let id = CorpusIdentity::new("x");
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let cache = Arc::clone(&cache);
                let calls = Arc::clone(&calls);
                let id = id.clone();
                tokio::spawn(async move {
                    identity_memo(&cache, id, move || {
                        let calls = Arc::clone(&calls);
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            tokio::task::yield_now().await;
                            Ok(Arc::new(view_fixture()))
                        }
                    })
                    .await
                    .map(|_| ())
                })
            })
            .collect();
        for h in handles {
            h.await.unwrap().unwrap();
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "single-flight: compute runs once"
        );
    }

    #[tokio::test]
    async fn a_computation_whose_caller_is_dropped_finishes_and_is_cached() {
        let cache = Arc::new(Mutex::new(None));
        let calls = Arc::new(AtomicUsize::new(0));
        let (started, running) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let caller = tokio::spawn({
            let cache = Arc::clone(&cache);
            let calls = Arc::clone(&calls);
            async move {
                identity_memo(&cache, CorpusIdentity::new("x"), move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let _ = started.send(());
                    let _ = released.await;
                    Ok(Arc::new(view_fixture()))
                })
                .await
                .map(|_| ())
            }
        });
        running.await.expect("the computation started");
        caller.abort();
        assert!(caller.await.expect_err("aborted caller").is_cancelled());
        let _ = release.send(());

        let again = Arc::clone(&calls);
        identity_memo(&cache, CorpusIdentity::new("x"), move || async move {
            again.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::new(view_fixture()))
        })
        .await
        .expect("the cached view");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn computations_queued_by_callers_that_left_do_not_run_after_a_failure() {
        let cache = Arc::new(Mutex::new(None));
        let calls = Arc::new(AtomicUsize::new(0));
        let (release, released) = tokio::sync::watch::channel(false);
        let held = cache.lock().await;
        let mut callers: Vec<_> = (0..5)
            .map(|_| {
                let cache = Arc::clone(&cache);
                let calls = Arc::clone(&calls);
                let mut released = released.clone();
                tokio::spawn(async move {
                    identity_memo(&cache, CorpusIdentity::new("x"), move || async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let _ = released.wait_for(|released| *released).await;
                        Err(CorpusError::SqliteSidecar)
                    })
                    .await
                    .map(|_| ())
                })
            })
            .collect();
        tokio::task::yield_now().await;
        drop(held);
        while calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let first = callers.remove(0);
        for caller in callers {
            caller.abort();
            assert!(caller.await.expect_err("aborted caller").is_cancelled());
        }

        release.send(true).expect("a waiting computation");
        assert!(first.await.expect("the first caller").is_err());
        drop(cache.lock().await);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn memo_rebuilds_on_identity_change_but_reuses_same_identity() {
        let cache = Arc::new(Mutex::new(None));
        let calls = Arc::new(AtomicUsize::new(0));
        let compute = || {
            let calls = Arc::clone(&calls);
            move || async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(Arc::new(view_fixture()))
            }
        };
        identity_memo(&cache, CorpusIdentity::new("a"), compute())
            .await
            .unwrap();
        identity_memo(&cache, CorpusIdentity::new("a"), compute())
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1); // cache hit
        identity_memo(&cache, CorpusIdentity::new("b"), compute())
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2); // rebuilt on change
    }

    #[tokio::test]
    async fn memo_does_not_cache_failures() {
        let cache = Arc::new(Mutex::new(None));
        let id = CorpusIdentity::new("x");
        let err = identity_memo(&cache, id.clone(), || async {
            Err(CorpusError::InvalidFormat {
                component: "provenance.sqlite",
                message: "injected".into(),
            })
        })
        .await;
        assert!(err.is_err());
        assert!(cache.lock().await.is_none());
        let ok = identity_memo(&cache, id, || async { Ok(Arc::new(view_fixture())) }).await;
        assert!(ok.is_ok());
        assert!(cache.lock().await.is_some());
    }
}
