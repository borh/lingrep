use std::io;
use std::sync::Arc;

use crossbeam_channel::Sender;
use lingrep_core::execution::{CancellationFlag, ExecutionError, MatchSink, RunOutcome};
use lingrep_core::fsm::CompiledCatalog;

use super::{Scan, TaskHandle, kwic::KwicSink, surface::SurfaceSink};
use crate::error::CliError;
use crate::interactive_execution::InteractiveExecution;
use crate::tui::cache::PagedResult;
use crate::tui::message::ExplorerMessage;
use crate::tui::paged_store::PagedStoreWriter;
use crate::tui::types::{Detail, ErrorCode, PatternId, RequestId};

pub(crate) struct DetailWorker {
    pub detail: Detail,
    pub request_id: RequestId,
    pub pattern_id: PatternId,
    pub pattern_name: String,
    pub scan: Arc<Scan>,
    pub execution: Arc<InteractiveExecution>,
}

struct Failure(Option<ErrorCode>, String);

impl Failure {
    fn cancelled() -> Self {
        Self(Some(ErrorCode::Cancelled), "Processing cancelled".into())
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        let code = (error.kind() == io::ErrorKind::StorageFull).then_some(ErrorCode::CacheError);
        Self(code, error.to_string())
    }
}

impl DetailWorker {
    pub(crate) fn spawn(self, tx: Sender<ExplorerMessage>) -> TaskHandle {
        let Self {
            detail,
            request_id,
            pattern_id,
            ..
        } = self;
        TaskHandle::spawn(request_id, move |cancel| {
            let message = self.run(&cancel).unwrap_or_else(|Failure(code, error)| {
                ExplorerMessage::DetailFailed {
                    detail,
                    request_id,
                    pattern_id,
                    code,
                    error,
                }
            });
            let _ = tx.send(message);
        })
    }

    fn run(self, cancel: &CancellationFlag) -> Result<ExplorerMessage, Failure> {
        let Self {
            detail,
            request_id,
            pattern_id,
            pattern_name,
            scan,
            execution,
        } = self;
        let matcher = scan
            .matcher("tui.lx")
            .map_err(|error| Failure(Some(ErrorCode::PatternError), error))?;
        let budget = execution.temp_budget();
        match detail {
            Detail::Surface => {
                let mut sink = SurfaceSink::new(pattern_name, budget.clone())?;
                collect(&execution, matcher, cancel, &mut sink)?;
                let result = sink
                    .finish(budget, cancel)
                    .and_then(PagedResult::load_initial)
                    .map_err(|error| {
                        if cancel.is_cancelled() {
                            Failure::cancelled()
                        } else {
                            error.into()
                        }
                    })?;
                Ok(ExplorerMessage::SurfaceFinished {
                    request_id,
                    pattern_id,
                    result,
                })
            }
            Detail::Kwic => {
                let mut sink = KwicSink {
                    pattern_name,
                    writer: PagedStoreWriter::new(budget)?,
                };
                collect(&execution, matcher, cancel, &mut sink)?;
                let result = PagedResult::load_initial(sink.writer.finish()?)?;
                Ok(ExplorerMessage::KwicFinished {
                    request_id,
                    pattern_id,
                    result,
                })
            }
        }
    }
}

fn collect(
    execution: &InteractiveExecution,
    matcher: &CompiledCatalog,
    cancel: &CancellationFlag,
    sink: &mut impl MatchSink,
) -> Result<(), Failure> {
    match execution.execute(matcher, cancel, sink, &mut |_, _| {}) {
        Ok(RunOutcome::Completed(_)) => Ok(()),
        Ok(RunOutcome::Cancelled(_)) => Err(Failure::cancelled()),
        Err(CliError::Execution(ExecutionError::SinkIo(error))) => Err(error.into()),
        Err(error) => Err(Failure(None, error.to_string())),
    }
}
