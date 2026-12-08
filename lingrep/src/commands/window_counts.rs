use std::collections::BTreeMap;
use std::io::{self, BufWriter, Write};
use std::num::NonZeroU64;

use lingrep_core::execution::{
    ExecutionError, ExecutionProgress, MatchSink, PolicySelection, Publication, SentenceLocation,
    SinkControl,
};
use lingrep_core::fsm::{CompileOutput, Match, PublishedRecord};
use lingrep_core::token_match::TokenSequence;
use lingrep_corpus::SentenceWindows;

use super::CommandOutcome;
use super::query_completion::FilesystemCompletion;
use super::query_resolution::{
    MatchingQuerySession, MatchingQuerySpec, MatchingRunOutcome, QueryProjection, QuerySampling,
    SentenceVisits, SourceProfile,
};
use super::query_support::{
    Finished, execution_output_error, execution_output_io, finish_run, with_run_id,
};
use crate::cli::{ExecutionCliConfig, SummarizeArgs};
use crate::error::CliError;
use crate::presentation::{OutputMode, ResultDelivery};
use crate::protocol::query::{QueryMode, RunCorpus};
use crate::protocol::window_counts::{
    WindowCountsComplete, WindowCountsData, WindowCountsEnvelope, WindowCountsEvent,
    WindowCountsRun, WindowPositionBasis,
};
use crate::protocol::{write_jsonl, write_jsonl_buffered};
use crate::terminal::{PresentationProgress, TerminalArbiter};

pub(super) fn run(
    args: &SummarizeArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    size: NonZeroU64,
    compiled: &CompileOutput,
    catalog_fingerprint: String,
    patterns: Vec<String>,
) -> Result<CommandOutcome, CliError> {
    if args.input.corpus.is_none() && !args.cache.cache {
        return Err(CliError::InvalidArgs(
            "--by-window requires a prepared corpus: pass --corpus or --cache".into(),
        ));
    }
    let corpus = crate::corpus_mode::resolve(
        &args.input,
        &args.cache,
        &args.input.markdown,
        config,
        terminal,
        OutputMode::Jsonl,
    )?;
    let Some(path) = corpus.corpus.as_deref() else {
        return Err(CliError::InvalidArgs(
            "--by-window requires a prepared corpus".into(),
        ));
    };
    let count_skipped_tokens = args.window_position_basis == Some(WindowPositionBasis::AllTokens)
        && args.exclude_sentences.is_some();
    let (session, token_reader) = MatchingQuerySession::open_with_token_reader(
        MatchingQuerySpec {
            input: &args.input,
            selected_corpus: Some(path),
            compiled,
            projection: QueryProjection {
                selected: &[],
                additional: &[],
                all: false,
            },
            scope_clause: None,
            document: args.selection.document,
            exclude_sentences: args.exclude_sentences.as_deref(),
            profile: SourceProfile::Matching(QueryMode::Summarize),
            char_offsets: false,
            metadata_projection: None,
            sampling: QuerySampling::None,
            sentence_visits: SentenceVisits::All,
            needs_provenance: false,
        },
        config,
        terminal,
        count_skipped_tokens,
    )?;
    let RunCorpus::Prepared {
        source_identity,
        analysis_identity,
    } = session.lifecycle.run_corpus()
    else {
        return Err(CliError::InvalidArgs(
            "--by-window requires a prepared corpus".into(),
        ));
    };
    let run_id = session.run_id.clone();
    let mut sink = WindowSink {
        writer: BufWriter::with_capacity(256 * 1024, io::stdout().lock()),
        scratch: Vec::new(),
        windows: SentenceWindows::new(size, token_reader),
        by_token_width: args.by_token_width,
        current: None,
        windows_emitted: 0,
    };
    sink.write(WindowCountsEvent::Run(WindowCountsRun {
        run_id: run_id.clone(),
        source_identity,
        analysis_identity,
        catalog_fingerprint,
        window_size: size.get(),
        position_basis: args.window_position_basis,
        patterns,
        sentence_exclusions: session.run.sentence_exclusions.clone(),
    }))?;
    with_run_id(run_id, || {
        let presentation = PresentationProgress::stderr(
            &config.stderr,
            config.progress,
            OutputMode::Jsonl,
            ResultDelivery::Streaming,
        );
        let mut progress = |progress: ExecutionProgress, _sink: &WindowSink<_>| {
            let sentences = progress.sentences_matched;
            presentation.snapshot(move || format!("matched {sentences} sentences"));
        };
        let outcome = session.execute(
            Publication::from(PolicySelection::Apply),
            config,
            terminal,
            &mut sink,
            &mut progress,
        )?;
        presentation.finish();
        let completed = match outcome {
            MatchingRunOutcome::Completed(completed) => *completed,
            MatchingRunOutcome::Cancelled => return Ok(CommandOutcome::Cancelled),
        };
        completed
            .metrics
            .write_post_run_notices(compiled, config, false, None, false)?;
        let finished = finish_run(
            terminal,
            || {
                completed.lifecycle.complete(
                    FilesystemCompletion::Full,
                    completed.metrics.source_stats.filesystem_observation(),
                )
            },
            |_| Ok(Some(())),
            || {
                completed
                    .metrics
                    .source_stats
                    .oversized_sentence_omissions()
            },
        )?;
        if finished == Finished::Cancelled {
            return Ok(CommandOutcome::Cancelled);
        }
        sink.publish_window()?;
        sink.write(WindowCountsEvent::Complete(WindowCountsComplete {
            windows: sink.windows_emitted,
        }))?;
        sink.writer.flush().map_err(execution_output_io)?;
        Ok(CommandOutcome::Success)
    })
}

struct WindowSink<W> {
    writer: W,
    scratch: Vec<u8>,
    windows: SentenceWindows,
    by_token_width: bool,
    current: Option<WindowCountsData>,
    windows_emitted: u64,
}

impl<W: Write> WindowSink<W> {
    fn write(&mut self, event: WindowCountsEvent) -> Result<(), ExecutionError> {
        write_jsonl(&mut self.writer, &WindowCountsEnvelope::new(event))
            .map_err(execution_output_error)
    }

    fn publish_window(&mut self) -> Result<(), ExecutionError> {
        if let Some(window) = self.current.take() {
            write_jsonl_buffered(
                &mut self.writer,
                &mut self.scratch,
                &WindowCountsEnvelope::new(WindowCountsEvent::Window(window)),
            )
            .map_err(execution_output_error)?;
            self.windows_emitted = add(self.windows_emitted, 1)?;
        }
        Ok(())
    }

    fn count<'a>(
        &mut self,
        location: &SentenceLocation,
        words: usize,
        records: impl ExactSizeIterator<Item = (&'a str, usize)>,
    ) -> Result<SinkControl, ExecutionError> {
        let document_ordinal = location.document_ordinal;
        let words = u64::try_from(words).map_err(|_| ExecutionError::ResourceAccounting)?;
        let window_ordinal = self.windows.assign(location, words)?;
        if self.current.as_ref().is_some_and(|window| {
            window.document_ordinal != document_ordinal || window.window_ordinal != window_ordinal
        }) {
            self.publish_window()?;
        }
        let window = self.current.get_or_insert_with(|| WindowCountsData {
            document_ordinal,
            window_ordinal,
            token_width_counts: self.by_token_width.then(BTreeMap::new),
            ..WindowCountsData::default()
        });
        window.tokens = add(window.tokens, words)?;
        window.sentences = add(window.sentences, 1)?;
        let records_emitted = records.len();
        for (name, width) in records {
            increment(&mut window.counts, name)?;
            if let Some(widths) = &mut window.token_width_counts {
                let counts = if let Some(counts) = widths.get_mut(name) {
                    counts
                } else {
                    widths.entry(name.to_owned()).or_default()
                };
                let entry = counts.entry(width as u64).or_default();
                *entry = add(*entry, 1)?;
            }
        }
        Ok(SinkControl::Continue { records_emitted })
    }
}

impl<W: Write> MatchSink for WindowSink<W> {
    type Error = ExecutionError;

    fn push(
        &mut self,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        self.count(
            location,
            sentence.len(),
            matches
                .iter()
                .map(|m| (m.pattern.as_str(), m.end - m.start)),
        )
    }

    fn push_records(
        &mut self,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        records: Vec<PublishedRecord>,
    ) -> Result<SinkControl, ExecutionError> {
        self.count(
            location,
            sentence.len(),
            records
                .iter()
                .map(|record| (record.name.as_str(), record.end - record.start)),
        )
    }

    fn finish_batch(&mut self) -> Result<(), ExecutionError> {
        self.writer.flush().map_err(execution_output_io)
    }
}

fn increment(counts: &mut BTreeMap<String, u64>, name: &str) -> Result<(), ExecutionError> {
    if let Some(count) = counts.get_mut(name) {
        *count = add(*count, 1)?;
    } else {
        counts.insert(name.to_owned(), 1);
    }
    Ok(())
}

fn add(left: u64, right: u64) -> Result<u64, ExecutionError> {
    left.checked_add(right)
        .ok_or(ExecutionError::ResourceAccounting)
}
