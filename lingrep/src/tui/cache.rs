use crate::tui::types::{PatternId, RequestId};
use lru::LruCache;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::tui::paged_store::{DEFAULT_PAGE_ROWS, PagedStore};
#[derive(Debug, Clone)]
pub struct ResultCache {
    pub frequencies: LruCache<RequestId, HashMap<PatternId, u64>>,
    pub(crate) surface: Displayed<SurfaceEntry>,
    pub(crate) kwic: Displayed<KwicLine>,
    pub config: CacheConfig,
}

type DetailKey = (RequestId, PatternId);

#[derive(Debug, Clone)]
pub(crate) struct Displayed<T> {
    current: Option<(DetailKey, PagedResult<T>)>,
}

impl<T> Displayed<T> {
    pub(crate) fn show(&mut self, key: DetailKey, result: PagedResult<T>) {
        self.current = Some((key, result));
    }

    pub(crate) fn get(&self, key: DetailKey) -> Option<&PagedResult<T>> {
        let (active, result) = self.current.as_ref()?;
        (*active == key).then_some(result)
    }

    pub(crate) fn get_mut(&mut self, key: DetailKey) -> Option<&mut PagedResult<T>> {
        let (active, result) = self.current.as_mut()?;
        (*active == key).then_some(result)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct SurfaceEntry {
    pub form: String,
    pub count: u64,
}

pub use crate::output::KwicLine;

#[derive(Debug, Clone)]
pub(crate) struct PagedResult<T> {
    pub(crate) store: Arc<PagedStore<T>>,
    pub window: Vec<T>,
    pub window_start: usize,
}

impl<T> PagedResult<T>
where
    T: serde::de::DeserializeOwned,
{
    /// Reads the initial page from `store` on a worker thread before handing
    /// the ready [`PagedResult`] to the Elm model.
    pub(crate) fn load_initial(store: Arc<PagedStore<T>>) -> std::io::Result<Self> {
        let window = store.read_window(0, DEFAULT_PAGE_ROWS)?;
        Ok(Self {
            store,
            window,
            window_start: 0,
        })
    }

    pub fn len(&self) -> usize {
        usize::try_from(self.store.len()).unwrap_or(usize::MAX)
    }

    pub(crate) fn install_window(&mut self, window_start: usize, window: Vec<T>) {
        self.window_start = window_start;
        self.window = window;
    }
}

#[cfg(test)]
impl<T> PagedResult<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    pub(crate) fn from_rows(rows: &[T]) -> Self {
        let budget = Arc::new(lingrep_core::spill::TempBudget::new(u64::MAX));
        let mut writer = crate::tui::paged_store::PagedStoreWriter::new(budget).unwrap();
        for row in rows {
            writer.push(row).unwrap();
        }
        Self::load_initial(writer.finish().unwrap()).unwrap()
    }
}

#[derive(Debug, Clone)]
pub struct CacheConfig {
    pub max_requests: usize,
    /// Retained for API compatibility. Each detail view holds one result.
    pub max_patterns_per_request: usize,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_requests: 5,
            max_patterns_per_request: 50,
        }
    }
}

impl ResultCache {
    pub fn new(config: CacheConfig) -> Self {
        Self {
            frequencies: LruCache::new(
                NonZeroUsize::new(config.max_requests).unwrap_or(NonZeroUsize::MIN),
            ),
            surface: Displayed { current: None },
            kwic: Displayed { current: None },
            config,
        }
    }
}

impl Default for ResultCache {
    fn default() -> Self {
        Self::new(CacheConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_cache() -> ResultCache {
        ResultCache::new(CacheConfig {
            max_requests: 2,
            max_patterns_per_request: 3,
        })
    }

    #[test]
    fn test_cache_insert_and_get() {
        let mut cache = make_cache();
        let req_id = RequestId(1);

        let mut freqs = HashMap::new();
        freqs.insert(PatternId(0), 100);
        cache.frequencies.put(req_id, freqs);

        let result = cache.frequencies.get(&req_id);
        assert!(result.is_some());
        assert_eq!(result.unwrap().get(&PatternId(0)), Some(&100));
    }

    #[test]
    fn test_cache_eviction() {
        let mut cache = make_cache();

        cache.frequencies.put(RequestId(1), HashMap::new());
        cache.frequencies.put(RequestId(2), HashMap::new());

        cache.frequencies.put(RequestId(3), HashMap::new());

        assert!(cache.frequencies.get(&RequestId(1)).is_none());
        assert!(cache.frequencies.get(&RequestId(2)).is_some());
        assert!(cache.frequencies.get(&RequestId(3)).is_some());
    }

    #[test]
    fn default_cache_retains_request_history_and_starts_without_details() {
        let cache = ResultCache::default();
        assert_eq!(cache.config.max_requests, 5);
        assert_eq!(cache.config.max_patterns_per_request, 50);
        assert_eq!(cache.frequencies.cap().get(), 5);
        assert!(cache.surface.current.is_none());
        assert!(cache.kwic.current.is_none());
    }

    #[test]
    fn displayed_rows_require_both_the_request_and_pattern() {
        let mut cache = make_cache();
        let key = (RequestId(1), PatternId(0));
        cache.surface.show(
            key,
            PagedResult::from_rows(&[SurfaceEntry {
                form: "だ".into(),
                count: 10,
            }]),
        );
        assert!(cache.surface.get((RequestId(2), key.1)).is_none());
        assert!(cache.surface.get_mut((key.0, PatternId(1))).is_none());
        let result = cache.surface.get(key).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result.window[0].form, "だ");
    }
}
