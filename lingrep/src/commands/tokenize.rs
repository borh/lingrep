//! Bounded tokenization and `lingrep.tokenize/v1` publication.

use std::io::{self, Write};
use std::time::Instant;

use lingrep_core::execution::{
    ExecutionBatch, ExecutionError, ExecutionLimits as MatcherLimits, SentenceBatchSource,
};

use super::CommandOutcome;
use super::conllu_export::{self, ConlluExport};
use super::query_completion::FilesystemCompletion;
use super::query_resolution::{CorpusSourceSpec, OpenedCorpus, SourceProfile, SourceSentences};
use super::query_support::{
    execution_output_error, execution_output_io, random_id, token_evidence, with_run_id,
};
use crate::cli::{ExecutionCliConfig, TokenizeArgs};
use crate::error::CliError;
use crate::output::{TokenizeTsvRow, write_tokenize_tsv};
use crate::presentation::{OutputMode, ResultDelivery, resolve_match_limit};
use crate::protocol::query::{
    Coverage, ExecutionLimits, PublishedProjection, ResourceHighWater, RunCorpus,
    TemporaryStorageLimits, Termination, TokenEvidence,
};
use crate::protocol::tokenize::{
    ReadingStatus, SentenceData, TokenizeComplete, TokenizeEnvelope, TokenizeEvent, TokenizeRun,
};
use crate::protocol::{write_jsonl, write_jsonl_buffered};
use crate::terminal::{PresentationProgress, TerminalArbiter};

#[derive(Debug)]
struct TokenizeCounts {
    sentences_emitted: u64,
    tokens_emitted: u64,
    max_tokenized_bytes: usize,
    termination: Termination,
}

struct SentencePublisher<'a, W> {
    writer: &'a mut W,
    scratch: Vec<u8>,
    output: OutputMode,
    projection: &'a PublishedProjection,
    stream_id: Option<String>,
    limit: Option<u64>,
    conllu: Option<&'a mut ConlluExport>,
    reading: Option<(&'a ExecutionCliConfig, &'a str)>,
}

impl<W: Write> SentencePublisher<'_, W> {
    fn stream(
        &mut self,
        source: &mut (impl SentenceBatchSource + ?Sized),
        limits: &MatcherLimits,
        terminal: &TerminalArbiter,
        mut progress: impl FnMut(u64, u64),
        invalid_batch_message: &str,
    ) -> Result<Option<TokenizeCounts>, ExecutionError> {
        let mut counts = TokenizeCounts {
            sentences_emitted: 0,
            tokens_emitted: 0,
            max_tokenized_bytes: 0,
            termination: Termination::Eof,
        };
        loop {
            if terminal.cancellation().is_cancelled() {
                return Ok(None);
            }
            if self
                .limit
                .is_some_and(|limit| counts.sentences_emitted >= limit)
            {
                counts.termination = Termination::ResultLimit;
                break;
            }
            let batch = source.next_batch(limits);
            if terminal.cancellation().is_cancelled() {
                return Ok(None);
            }
            let Some(batch) = batch? else { break };
            let ExecutionBatch::BoundTokenized { sentences, charges } = batch else {
                return Err(ExecutionError::Source {
                    ordinal: counts.sentences_emitted,
                    message: invalid_batch_message.into(),
                });
            };
            for (sentence, tokenized_bytes) in sentences.into_iter().zip(charges) {
                if terminal.cancellation().is_cancelled() {
                    return Ok(None);
                }
                if self
                    .limit
                    .is_some_and(|limit| counts.sentences_emitted >= limit)
                {
                    break;
                }
                let token_count = u64::try_from(sentence.value.words().len())
                    .map_err(|_| ExecutionError::ResourceAccounting)?;
                if let Some(export) = self.conllu.as_mut() {
                    export.sentence(self.writer, &sentence, self.projection.attributes())?;
                } else {
                    let input_id = self.reading.and_then(|_| {
                        super::tokenize_reading::document_field(&sentence.location, "id").cloned()
                    });
                    let reading_status = if let Some((config, run_id)) = self.reading {
                        if token_count == 0 {
                            super::query_support::write_warning(
                                &config.stderr,
                                config.diagnostic_format,
                                crate::protocol::diagnostic::DiagnosticStage::Input,
                                "reading_not_found",
                                format!(
                                    "No UniDic path matches the reading for {} record {}",
                                    sentence.location.source_name,
                                    sentence.location.document_ordinal + 1
                                ),
                                Some(run_id),
                                Vec::new(),
                            )
                            .map_err(execution_output_io)?;
                        }
                        Some(if token_count == 0 {
                            ReadingStatus::NoMatch
                        } else {
                            ReadingStatus::Matched
                        })
                    } else {
                        None
                    };
                    publish_projection_buffered(
                        self.writer,
                        &mut self.scratch,
                        &TokenizeEnvelope::new(TokenizeEvent::Sentence(SentenceData {
                            corpus_sentence_ordinal: sentence.location.corpus_sentence_ordinal,
                            source_name: sentence.location.source_name.to_string(),
                            stream_id: self.stream_id.clone(),
                            input_id,
                            reading_status,
                            document_ordinal: sentence.location.document_ordinal,
                            document_sentence_ordinal: sentence.location.document_sentence_ordinal,
                            tokens: token_evidence(
                                sentence.value.words(),
                                0..sentence.value.words().len(),
                                self.projection,
                            ),
                        })),
                        self.output,
                    )?;
                }
                counts.max_tokenized_bytes = counts.max_tokenized_bytes.max(tokenized_bytes);
                counts.sentences_emitted = counts
                    .sentences_emitted
                    .checked_add(1)
                    .ok_or(ExecutionError::ResourceAccounting)?;
                counts.tokens_emitted = counts
                    .tokens_emitted
                    .checked_add(token_count)
                    .ok_or(ExecutionError::ResourceAccounting)?;
                if terminal.cancellation().is_cancelled() {
                    return Ok(None);
                }
            }
            self.writer.flush().map_err(execution_output_io)?;
            progress(counts.sentences_emitted, counts.tokens_emitted);
        }
        Ok(Some(counts))
    }
}

pub fn run(
    args: &TokenizeArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    if args.match_reading && output != OutputMode::Jsonl {
        return Err(CliError::InvalidArgs(
            "--match-reading requires --json".into(),
        ));
    }
    if args.match_reading
        && (args.input.input_format != Some(lingrep_core::corpus::CorpusFormat::Jsonl)
            || !matches!(config.analyzer, crate::cli::AnalyzerCliConfig::Vibrato)
            || config.segmentation != lingrep_core::analysis::SegmentationMode::Input
            || config.profile != lingrep_core::analysis::ExtractionProfile::Morphology)
    {
        return Err(CliError::InvalidArgs(
            "--match-reading requires --input-format jsonl with Vibrato morphology and input segmentation".into(),
        ));
    }
    let conllu = args.output_format.is_some();
    let limit = resolve_match_limit(output, args.limit);
    let resolved_corpus = crate::corpus_mode::resolve(
        &args.input,
        &args.cache,
        &args.input.markdown,
        config,
        terminal,
        output,
    )?;

    let started = Instant::now();
    let mut opened = OpenedCorpus::open(
        &args.input,
        resolved_corpus.corpus.as_deref(),
        config,
        terminal,
    )?;
    let user_lexicon_blake3 = args
        .user_lexicon
        .as_deref()
        .map(|path| {
            let csv =
                super::tokenize_reading::read_lexicon(path, config.limits.max_input_record_bytes)?;
            opened.apply_reading_lexicon(path, &csv)?;
            Ok::<_, CliError>(blake3::hash(&csv).to_hex().to_string())
        })
        .transpose()?;
    let bound_projection = opened.full_projection()?;
    // `tokenize` publishes the tokenizer's own output, so every attribute is
    // in scope by definition. Built once for the selected schema.
    let full_projection = PublishedProjection::new(opened.schema().keys());
    let metadata = if args.match_reading {
        Some(lingrep_core::corpus::SourceMetadataProjection::new(vec![
            "@document.id".into(),
            "@document.reading".into(),
        ])?)
    } else {
        conllu.then(conllu_export::metadata).transpose()?
    };
    let resolved = opened.into_source(
        CorpusSourceSpec {
            sentences: SourceSentences::All(metadata),
            reading_constraint: args.match_reading,
            ..CorpusSourceSpec::new(SourceProfile::TokenStream, bound_projection.clone())
        },
        config,
    )?;
    let mut export = if conllu {
        let export = ConlluExport::new(resolved.pretokenized_conllu)
            .with_provenance(resolved.provenance.clone());
        Some(if limit.is_some() {
            export.with_prefix_budget(config.max_temp_bytes)
        } else {
            export
        })
    } else {
        None
    };
    let mut stream = resolved.into_bound_stream(bound_projection, args.match_reading)?;

    let presentation_progress = PresentationProgress::stderr(
        &config.stderr,
        config.progress,
        output,
        ResultDelivery::Streaming,
    );
    let run_corpus = stream.lifecycle.run_corpus();
    let prepared = matches!(run_corpus, RunCorpus::Prepared { .. });
    let limits = if prepared {
        MatcherLimits {
            // Prepared tokenization publishes one sentence at a time, matching
            // the direct path's exact resident-token boundary.
            max_stage_sentences: 1,
            ..config.limits
        }
    } else {
        config.limits
    };
    limits.validate()?;
    let execution_limits = ExecutionLimits {
        max_sentence_bytes: limits.max_sentence_bytes as u64,
        max_stage_sentences: limits.max_stage_sentences as u64,
        max_stage_input_bytes: limits.max_stage_input_bytes as u64,
        max_tokenized_bytes: limits.max_tokenized_bytes as u64,
    };
    let sentence_stream_id = match &run_corpus {
        RunCorpus::Stdin { stream_id } => Some(stream_id.clone()),
        RunCorpus::Prepared { .. } | RunCorpus::Direct { .. } => None,
    };

    let run_id = random_id();
    let run = TokenizeEnvelope::new(TokenizeEvent::Run(Box::new(TokenizeRun {
        run_id: run_id.clone(),
        ling_version: Some(env!("CARGO_PKG_VERSION").into()),
        reading_constraint: args.match_reading.then_some(true),
        user_lexicon_blake3,
        analyzer: stream.run.analyzer,
        corpus: run_corpus,
        dictionary_identity: stream.run.dictionary_identity,
        reader_identity: stream.run.reader_identity,
        token_schema_identity: stream.run.token_schema_identity,
        execution_limits: execution_limits.clone(),
        temporary_storage_limits: TemporaryStorageLimits {
            max_temp_bytes: config.max_temp_bytes,
        },
        traversal_limits: stream.run.traversal_limits,
        // Tokenization is ordered and sentence-at-a-time, so its resident-token
        // bound is exact. Report that effective execution width rather than the
        // shared CLI's requested pool size.
        worker_count: 1,
    })));

    let invalid_batch_message = if prepared {
        "prepared tokenization source returned raw text"
    } else {
        "native tokenization source returned non-bound data"
    };
    with_run_id(run_id.clone(), || {
        let stdout = io::stdout();
        let mut writer = io::BufWriter::with_capacity(256 * 1024, stdout.lock());
        if !conllu {
            publish_projection(&mut writer, &run, output)?;
            writer.flush().map_err(execution_output_io)?;
        }

        let Some(TokenizeCounts {
            sentences_emitted,
            tokens_emitted,
            max_tokenized_bytes,
            termination,
        }) = (SentencePublisher {
            writer: &mut writer,
            scratch: Vec::new(),
            output,
            projection: &full_projection,
            stream_id: sentence_stream_id,
            limit,
            conllu: export.as_mut(),
            reading: args.match_reading.then_some((config, &run_id)),
        })
        .stream(
            stream.source.as_mut(),
            &limits,
            terminal,
            |sentences_emitted, tokens_emitted| {
                presentation_progress.snapshot(move || {
                    if prepared {
                        format!(
                            "tokenized {sentences_emitted} prepared sentences, emitted {tokens_emitted} tokens"
                        )
                    } else {
                        format!(
                            "tokenized {sentences_emitted} sentences, emitted {tokens_emitted} tokens"
                        )
                    }
                });
            },
            invalid_batch_message,
        )?
        else {
            return Ok(CommandOutcome::Cancelled);
        };
        presentation_progress.finish();

        let (coverage, filesystem_completion) = match termination {
            Termination::Eof => (Coverage::Full, FilesystemCompletion::Full),
            Termination::ResultLimit => (Coverage::Prefix, FilesystemCompletion::PrefixUnavailable),
        };
        let source_stats = stream.source.into_stats();
        let (complete_corpus, inventory) = stream
            .lifecycle
            .complete(filesystem_completion, source_stats.filesystem_observation())?;

        if !terminal.try_claim_completion() {
            return Ok(CommandOutcome::Cancelled);
        }
        if let Some(export) = export {
            export.finish(&mut writer, termination)?;
            writer.flush().map_err(execution_output_io)?;
            return Ok(CommandOutcome::Success);
        }
        publish_projection(
            &mut writer,
            &TokenizeEnvelope::new(TokenizeEvent::Complete(TokenizeComplete {
                coverage,
                corpus: complete_corpus,
                sentences_emitted,
                tokens_emitted,
                elapsed_millis: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
                resources: ResourceHighWater {
                    staged_raw_bytes: source_stats
                        .max_staged_raw_bytes()
                        .try_into()
                        .unwrap_or(u64::MAX),
                    tokenized_bytes: max_tokenized_bytes.try_into().unwrap_or(u64::MAX),
                    temporary_storage_bytes: 0,
                    execution_limits,
                    temporary_storage_limits: TemporaryStorageLimits {
                        max_temp_bytes: config.max_temp_bytes,
                    },
                },
                inventory,
                termination,
            })),
            output,
        )?;
        writer.flush().map_err(execution_output_io)?;
        Ok(CommandOutcome::Success)
    })
}

fn publish_jsonl<W: Write>(writer: &mut W, event: &TokenizeEnvelope) -> Result<(), ExecutionError> {
    write_jsonl(writer, event).map_err(execution_output_error)
}

fn publish_projection_buffered<W: Write>(
    writer: &mut W,
    scratch: &mut Vec<u8>,
    envelope: &TokenizeEnvelope,
    output: OutputMode,
) -> Result<(), ExecutionError> {
    match output {
        OutputMode::Jsonl => {
            write_jsonl_buffered(writer, scratch, envelope).map_err(execution_output_error)
        }
        OutputMode::Human | OutputMode::Tsv => publish_projection(writer, envelope, output),
    }
}

fn token_surface(token: &TokenEvidence) -> Option<&str> {
    token
        .attributes
        .get("surface")
        .or_else(|| token.attributes.get("text"))
}

fn publish_projection<W: Write>(
    writer: &mut W,
    envelope: &TokenizeEnvelope,
    output: OutputMode,
) -> Result<(), ExecutionError> {
    match output {
        OutputMode::Jsonl => publish_jsonl(writer, envelope),
        OutputMode::Human => match &envelope.event {
            TokenizeEvent::Run(_) => Ok(()),
            TokenizeEvent::Sentence(sentence) => {
                write!(writer, "sentence {}:", sentence.corpus_sentence_ordinal)
                    .map_err(execution_output_io)?;
                for token in &sentence.tokens {
                    let surface = token_surface(token).unwrap_or("⟨missing⟩");
                    write!(writer, " {}", crate::output::sanitize_terminal(surface))
                        .map_err(execution_output_io)?;
                }
                writeln!(writer).map_err(execution_output_io)
            }
            TokenizeEvent::Complete(complete) => writeln!(
                writer,
                "full coverage; {} sentences, {} tokens; completed in {} ms",
                complete.sentences_emitted, complete.tokens_emitted, complete.elapsed_millis
            )
            .map_err(execution_output_io),
        },
        OutputMode::Tsv => match &envelope.event {
            TokenizeEvent::Sentence(sentence) => {
                for token in &sentence.tokens {
                    let attribute =
                        |name| token.attributes.get(name).unwrap_or_default().to_owned();
                    write_tokenize_tsv(
                        writer,
                        &TokenizeTsvRow {
                            corpus_sentence_ordinal: sentence.corpus_sentence_ordinal,
                            source_name: sentence.source_name.clone(),
                            document_ordinal: sentence.document_ordinal,
                            document_sentence_ordinal: sentence.document_sentence_ordinal,
                            token_index: token.index,
                            orth: token_surface(token).unwrap_or_default().to_owned(),
                            lemma: attribute("lemma"),
                            pos: attribute("upos"),
                            cform: attribute("unidic.cform"),
                        },
                    )
                    .map_err(execution_output_error)?;
                }
                Ok(())
            }
            TokenizeEvent::Run(_) | TokenizeEvent::Complete(_) => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lingrep_core::corpus::DocumentId;
    use lingrep_core::execution::{
        BoundSentenceInput, EnhancedGraphInput, ExecutionSentence, SentenceLocation,
    };
    use lingrep_core::token_match::{BoundTokenSentence, TokenSchema};

    use super::*;
    use crate::error::{exit_code, termination_for_signal};

    struct TestSource<F>(F);

    impl<F> SentenceBatchSource for TestSource<F>
    where
        F: FnMut() -> Result<Option<ExecutionBatch>, ExecutionError>,
    {
        fn next_batch(
            &mut self,
            _: &MatcherLimits,
        ) -> Result<Option<ExecutionBatch>, ExecutionError> {
            (self.0)()
        }
        fn wants_lookahead(&self) -> bool {
            false
        }
    }

    fn batch() -> ExecutionBatch {
        let schema = TokenSchema::from_keys(["text"]).unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let sentences: Vec<_> = (0..2)
            .map(|ordinal| ExecutionSentence {
                location: SentenceLocation {
                    lookaround_divisions: None,
                    source_metadata: None,
                    corpus_sentence_ordinal: ordinal,
                    document_id: DocumentId::new(0),
                    document_ordinal: 0,
                    document_sentence_ordinal: ordinal,
                    source_name: Arc::from("fixture.txt"),
                },
                value: BoundSentenceInput::new(
                    BoundTokenSentence::from_projected_values(
                        &projection,
                        1,
                        vec![Some("猫".into())],
                    )
                    .unwrap(),
                    EnhancedGraphInput::NotRequested,
                ),
            })
            .collect();
        let charges = sentences
            .iter()
            .map(|sentence| sentence.value.resident_bytes().unwrap())
            .collect();
        ExecutionBatch::bound_tokenized_with_charges(sentences, charges)
    }

    fn publish(
        source: &mut impl SentenceBatchSource,
        terminal: &TerminalArbiter,
        writer: &mut impl Write,
    ) -> Result<Option<TokenizeCounts>, ExecutionError> {
        let schema = TokenSchema::from_keys(["text"]).unwrap();
        SentencePublisher {
            writer,
            scratch: Vec::new(),
            output: OutputMode::Jsonl,
            projection: &PublishedProjection::new(schema.keys()),
            stream_id: Some("test-stream".into()),
            limit: None,
            conllu: None,
            reading: None,
        }
        .stream(
            source,
            &MatcherLimits::default(),
            terminal,
            |_, _| {},
            "invalid test batch",
        )
    }

    fn winning_exit_code(terminal: &TerminalArbiter) -> i32 {
        exit_code(termination_for_signal(terminal.winning_signal().unwrap()).unwrap())
    }

    #[test]
    fn cancellation_before_publication_does_not_pull_or_write() {
        let terminal = TerminalArbiter::new();
        assert!(terminal.try_cancel(signal_hook::consts::SIGTERM));
        let mut source = TestSource(|| panic!("cancelled execution must not pull input"));
        let mut output = Vec::new();
        assert!(
            publish(&mut source, &terminal, &mut output)
                .unwrap()
                .is_none()
        );
        assert!(output.is_empty());
        assert_eq!(winning_exit_code(&terminal), 143);
    }

    #[test]
    fn cancellation_after_analysis_discards_the_unpublished_batch_for_both_signals() {
        for (signal, expected_exit) in [
            (signal_hook::consts::SIGINT, 130),
            (signal_hook::consts::SIGTERM, 143),
        ] {
            let terminal = TerminalArbiter::new();
            let mut source = TestSource(|| {
                assert!(terminal.try_cancel(signal));
                Ok(Some(batch()))
            });
            let mut output = Vec::new();
            assert!(
                publish(&mut source, &terminal, &mut output)
                    .unwrap()
                    .is_none()
            );
            assert!(output.is_empty());
            assert_eq!(winning_exit_code(&terminal), expected_exit);
        }
    }

    struct CancellingWriter<'a> {
        terminal: &'a TerminalArbiter,
        output: Vec<u8>,
        fail: bool,
        signal: i32,
    }

    impl Write for CancellingWriter<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.terminal.try_cancel(self.signal);
            if self.fail {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"));
            }
            self.output.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn cancellation_during_publication_commits_one_complete_record_and_skips_the_next() {
        let terminal = TerminalArbiter::new();
        let mut source = TestSource(|| Ok(Some(batch())));
        let mut writer = CancellingWriter {
            terminal: &terminal,
            output: Vec::new(),
            fail: false,
            signal: signal_hook::consts::SIGINT,
        };
        assert!(
            publish(&mut source, &terminal, &mut writer)
                .unwrap()
                .is_none()
        );
        assert_eq!(writer.output.last(), Some(&b'\n'));
        let envelope: TokenizeEnvelope = serde_json::from_slice(&writer.output).unwrap();
        let TokenizeEvent::Sentence(sentence) = envelope.event else {
            panic!("sentence record")
        };
        assert_eq!(sentence.corpus_sentence_ordinal, 0);
        assert_eq!(sentence.stream_id.as_deref(), Some("test-stream"));
        assert_eq!(sentence.tokens.len(), 1);
        assert_eq!(winning_exit_code(&terminal), 130);
    }

    #[test]
    fn output_failure_during_started_publication_wins_over_cancellation() {
        let terminal = TerminalArbiter::new();
        let mut source = TestSource(|| Ok(Some(batch())));
        let mut writer = CancellingWriter {
            terminal: &terminal,
            output: Vec::new(),
            fail: true,
            signal: signal_hook::consts::SIGTERM,
        };
        let error = publish(&mut source, &terminal, &mut writer).unwrap_err();
        assert!(matches!(
            error,
            ExecutionError::Output {
                kind: io::ErrorKind::BrokenPipe,
                ..
            }
        ));
        assert!(writer.output.is_empty());
        assert_eq!(exit_code(CliError::from(error).termination()), 1);
        assert_eq!(winning_exit_code(&terminal), 143);
    }

    #[test]
    fn cancellation_during_a_failed_source_pull_wins_over_the_source_error() {
        for (signal, expected_exit) in [
            (signal_hook::consts::SIGINT, 130),
            (signal_hook::consts::SIGTERM, 143),
        ] {
            let terminal = TerminalArbiter::new();
            let mut source = TestSource(|| {
                assert!(terminal.try_cancel(signal));
                Err(ExecutionError::Source {
                    ordinal: 7,
                    message: "simultaneous source failure".into(),
                })
            });
            let mut output = Vec::new();
            assert!(
                publish(&mut source, &terminal, &mut output)
                    .unwrap()
                    .is_none()
            );
            assert!(output.is_empty());
            assert_eq!(winning_exit_code(&terminal), expected_exit);
        }
    }
}
