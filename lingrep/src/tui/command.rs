use std::path::PathBuf;
use std::sync::Arc;

use crate::tui::cache::{KwicLine, SurfaceEntry};
use crate::tui::paged_store::PagedStore;
use crate::tui::types::{Detail, PatternId, RequestId, TaskKind};

#[derive(Debug)]
pub(crate) enum Command {
    StartPattern {
        request_id: RequestId,
        pattern_text: String,
    },
    StartDetail {
        detail: Detail,
        request_id: RequestId,
        pattern_id: PatternId,
        pattern_name: String,
        pattern_text: String,
    },
    StartPlayground {
        request_id: RequestId,
        pattern_text: String,
        sample_text: String,
        stored: Option<Arc<crate::interactive_execution::StoredPlaygroundSentence>>,
    },
    OpenStoredPlayground {
        request_id: RequestId,
        ordinal: u64,
    },
    Io(IoJob),
    Cancel {
        kind: TaskKind,
        request_id: RequestId,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PageRequest {
    pub key: (RequestId, PatternId),
    pub page_request_id: u64,
    pub start: usize,
}

#[derive(Debug)]
pub(crate) enum IoJob {
    ReloadPatternFile { path: PathBuf, reload_count: u64 },
    LoadSurfaceWindow(PageRequest, Arc<PagedStore<SurfaceEntry>>),
    LoadKwicWindow(PageRequest, Arc<PagedStore<KwicLine>>),
}
