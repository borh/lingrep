use std::collections::BTreeMap;
use std::io::{self, BufWriter, Write};
use std::num::NonZeroU64;

use lingrep_core::execution::{
    ExecutionError, ExecutionProgress, MatchSink, PolicySelection, Publication, SentenceLocation,
    SinkControl,
};
use lingrep_core::fsm::{CompileOutput, Match, PublishedRecord};
use lingrep_core::token_match::TokenSequence;

use super::CommandOutcome;
use super::query_resolution::{
    MatchingQuerySession, MatchingQuerySpec, MatchingRunOutcome, QueryProjection,
};
use super::query_support::{execution_output_error, execution_output_io};
use crate::cli::{ExecutionCliConfig, SummarizeArgs};
use crate::error::CliError;
use crate::presentation::{OutputMode, ResultDelivery};
use crate::protocol::query::{QueryMode, RunCorpus};
use crate::protocol::window_counts::{
    WindowCountsComplete, WindowCountsData, WindowCountsEnvelope, WindowCountsEvent,
    WindowCountsRun,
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
    let session = MatchingQuerySession::open(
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
            exclude_sentences: args.exclude_sentences.as_deref(),
            mode: QueryMode::Summarize,
            char_offsets: false,
            metadata_projection: None,
            block_sample: None,
            allow_selective: false,
            needs_provenance: false,
        },
        config,
        terminal,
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
        size,
        by_token_width: args.by_token_width,
        current: None,
        document_tokens: 0,
        windows_emitted: 0,
    };
    sink.write(WindowCountsEvent::Run(WindowCountsRun {
        run_id,
        source_identity,
        analysis_identity,
        catalog_fingerprint,
        window_size: size.get(),
        patterns,
        sentence_exclusions: session.run.sentence_exclusions.clone(),
    }))?;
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
        None,
        Publication::from(PolicySelection::Apply),
        config,
        terminal,
        &mut sink,
        &mut progress,
    )?;
    presentation.finish();
    let MatchingRunOutcome::Completed(completed) = outcome else {
        return Ok(CommandOutcome::Cancelled);
    };
    if completed
        .metrics
        .source_stats
        .oversized_sentence_omissions()
        .is_some()
    {
        return Err(ExecutionError::Sink(
            "window counts require every prepared sentence to fit the execution limits".into(),
        )
        .into());
    }
    completed
        .metrics
        .write_post_run_notices(compiled, config, false, None, false)?;
    if !terminal.try_claim_completion() {
        return Ok(CommandOutcome::Cancelled);
    }
    sink.publish_window()?;
    sink.write(WindowCountsEvent::Complete(WindowCountsComplete {
        windows: sink.windows_emitted,
    }))?;
    sink.writer.flush().map_err(execution_output_io)?;
    Ok(CommandOutcome::Success)
}

struct WindowSink<W> {
    writer: W,
    scratch: Vec<u8>,
    size: NonZeroU64,
    by_token_width: bool,
    current: Option<WindowCountsData>,
    document_tokens: u64,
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
        document_ordinal: u64,
        words: usize,
        records: impl ExactSizeIterator<Item = (&'a str, usize)>,
    ) -> Result<SinkControl, ExecutionError> {
        if self
            .current
            .as_ref()
            .is_some_and(|window| window.document_ordinal != document_ordinal)
        {
            self.publish_window()?;
            self.document_tokens = 0;
        }
        let window_ordinal = self.document_tokens / self.size.get();
        if self
            .current
            .as_ref()
            .is_some_and(|window| window.window_ordinal != window_ordinal)
        {
            self.publish_window()?;
        }
        let window = self.current.get_or_insert_with(|| WindowCountsData {
            document_ordinal,
            window_ordinal,
            token_width_counts: self.by_token_width.then(BTreeMap::new),
            ..WindowCountsData::default()
        });
        let words = u64::try_from(words).map_err(|_| ExecutionError::ResourceAccounting)?;
        window.tokens = add(window.tokens, words)?;
        window.sentences = add(window.sentences, 1)?;
        self.document_tokens = add(self.document_tokens, words)?;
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
            location.document_ordinal,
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
            location.document_ordinal,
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
