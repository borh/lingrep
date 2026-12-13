//! Exact bounded `summarize` orchestration and deferred publication.

use lingrep_core::fsm::metadata_projection::{
    MetadataPattern, MetadataProjection, PatternMetadataSelection,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::sync::Arc;
use std::time::Instant;

use lingrep_core::execution::{
    BatchOutputBudget, BlockMatcher, BlockSentenceRecords, CancellationFlag, EvaluatedBlockSummary,
    ExecutionError, ExecutionProgress, MatchSink, PolicySelection, Publication, SinkControl,
    cached_run_attributes, surface_group,
};
use lingrep_core::fsm::{
    BoundExecutionError, CatalogPolicy, CompileOutput, DefinitionHits, GroupBy, Match,
    MatchResourceError, PublishedRecord, RecordView,
};
use lingrep_core::spill::{BudgetedWriter, TempBudget, TempReservation};
use lingrep_core::token_match::TokenSequence as _;
use rayon::prelude::*;
use roaring::RoaringTreemap;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};

use super::CommandOutcome;
use super::query_completion::FilesystemCompletion;
use super::query_resolution::{
    MatchingQuerySession, MatchingQuerySpec, MatchingRunOutcome, QueryProjection, QuerySampling,
    SentenceVisits, SourceProfile,
};
use super::query_scope::{document_values, parse_scope};
use super::query_support::{
    Finished, QueryRunFields, attribute_key, execution_output_error, execution_output_io,
    finish_run, match_progress, projection_keys, publication, publish_run_and_definitions,
    query_run, with_run_id, write_vectors_notice, write_warning,
};
use crate::catalog_input::{AuthoredDefinition, load_and_compile_with_vectors};
use crate::cli::{ExecutionCliConfig, SummarizeArgs};
use crate::error::{CliError, FailureCode};
use crate::output::{SummaryTsvRow, sanitize_terminal, write_summary_tsv};
use crate::presentation::{OutputMode, ResultDelivery, resolve_summary_top};
use crate::protocol::diagnostic::DiagnosticStage;
use crate::protocol::query::{
    Coverage, DocumentData, InventoryStats, ProtocolKeyField, QueryComplete, QueryEnvelope,
    QueryEvent, QueryMode, SummaryData, SummaryGroupData, Termination,
};
use crate::protocol::{write_jsonl, write_jsonl_buffered};
use crate::summary::{
    AggregationGroup, AggregationInput, GroupingTally, MetadataValueTally, OwnedAggregationInput,
    SectionTally, SpillLayout, SummaryAggregator, SummaryPartition, SummaryRow, SummaryRows,
    VisitError, shard_hash,
};
use crate::terminal::PresentationProgress;
use crate::terminal::TerminalArbiter;
use crate::window_summary::{WindowPlan, WindowTally};

fn summary_pattern<'a>(
    pattern_names: &[&'a str],
    row: &SummaryRow,
) -> Result<&'a str, ExecutionError> {
    pattern_names
        .get(row.partition.pattern_ordinal as usize)
        .copied()
        .ok_or_else(|| ExecutionError::Output {
            kind: io::ErrorKind::InvalidData,
            message: "summary pattern ordinal is out of range".to_owned(),
        })
}

struct SummaryOutput<'a, W> {
    writer: &'a mut W,
    scratch: &'a mut Vec<u8>,
    output: OutputMode,
    pool: &'a rayon::ThreadPool,
}

const SUMMARY_PUBLISH_ROWS: usize = 16 * 1024;
const SUMMARY_SERIALIZE_ROWS: usize = 256;

impl<W: Write> SummaryOutput<'_, W> {
    fn write_summaries(
        &mut self,
        pattern_names: &[&str],
        rows: &mut [SummaryRow],
    ) -> Result<(), ExecutionError> {
        match self.output {
            OutputMode::Jsonl => {
                let serialized = self.pool.install(|| {
                    rows.par_chunks_mut(SUMMARY_SERIALIZE_ROWS)
                        .map(|rows| {
                            let mut lines = Vec::new();
                            for row in rows {
                                let pattern = summary_pattern(pattern_names, row)?;
                                serde_json::to_writer(
                                    &mut lines,
                                    &QueryEnvelope::new(QueryEvent::Summary(take_summary_data(
                                        pattern, row,
                                    ))),
                                )
                                .map_err(|error| execution_output_error(error.into()))?;
                                lines.push(b'\n');
                            }
                            Ok(lines)
                        })
                        .collect::<Vec<Result<Vec<u8>, ExecutionError>>>()
                });
                for lines in serialized {
                    self.writer
                        .write_all(&lines?)
                        .map_err(execution_output_io)?;
                }
                self.writer.flush().map_err(execution_output_io)
            }
            OutputMode::Tsv => rows.iter_mut().try_for_each(|row| {
                let pattern = summary_pattern(pattern_names, row)?;
                let group = if let Some(width) = row.partition.token_width() {
                    serde_json::json!({
                        "group": take_summary_data(pattern, row).group,
                        "token_width": width,
                    })
                    .to_string()
                } else {
                    aggregation_group_display(&row.group)
                };
                write_summary_tsv(
                    self.writer,
                    &SummaryTsvRow {
                        pattern: pattern.to_owned(),
                        rank: row.rank,
                        group,
                        count: row.count,
                    },
                )
                .map_err(execution_output_error)
            }),
            OutputMode::Human => rows.iter().try_for_each(|row| {
                let pattern = summary_pattern(pattern_names, row)?;
                writeln!(
                    self.writer,
                    "{:>8}  {}  {}{}",
                    row.count,
                    sanitize_terminal(pattern),
                    sanitize_terminal(&aggregation_group_display(&row.group)),
                    row.partition
                        .token_width()
                        .map_or_else(String::new, |width| format!(" ({width} tokens)"))
                )
                .map_err(execution_output_io)
            }),
        }
    }

    fn write_complete(&mut self, complete: &QueryComplete) -> Result<(), ExecutionError> {
        match self.output {
            OutputMode::Jsonl => write_jsonl(
                self.writer,
                &QueryEnvelope::new(QueryEvent::Complete(complete.clone())),
            )
            .map_err(execution_output_error),
            OutputMode::Human => {
                let unkeyed = match complete.counters.records_unkeyed {
                    0 => String::new(),
                    count => format!(", {count} without a key"),
                };
                writeln!(
                    self.writer,
                    "full coverage; {} records{unkeyed}; completed in {} ms",
                    complete.counters.records_emitted, complete.elapsed_millis
                )
                .map_err(execution_output_io)
            }
            OutputMode::Tsv => Ok(()),
        }
    }
}

fn publish_summary_rows_and_complete(
    finalized: &mut impl SummaryRows,
    top: Option<u64>,
    pattern_names: &[&str],
    mut complete: QueryComplete,
    writer: &mut SummaryOutput<'_, impl Write>,
) -> Result<u64, CliError> {
    let mut batch = Vec::with_capacity(SUMMARY_PUBLISH_ROWS);
    let mut publish = |batch: &mut Vec<SummaryRow>| -> Result<(), ExecutionError> {
        let written = writer.write_summaries(pattern_names, batch);
        batch.clear();
        written
    };
    let emitted = match finalized.visit(top, |row| {
        batch.push(row);
        if batch.len() == SUMMARY_PUBLISH_ROWS {
            publish(&mut batch)
        } else {
            Ok(())
        }
    }) {
        Ok(emitted) => {
            publish(&mut batch)?;
            emitted
        }
        Err(VisitError::Visitor(error)) => return Err(CliError::Execution(error)),
        Err(VisitError::Storage(error)) => return Err(CliError::Aggregation(error)),
    };
    complete.counters.records_emitted = emitted;
    writer.write_complete(&complete)?;
    Ok(emitted)
}

enum SummarizeMode<'a> {
    Corpus,
    ByDocument {
        metadata_projection: Option<lingrep_core::corpus::SourceMetadataProjection>,
    },
    BySection,
    ByMetadata {
        key: &'a str,
    },
    WriteTable {
        path: &'a std::path::Path,
    },
}

impl<'a> SummarizeMode<'a> {
    fn parse(
        args: &'a SummarizeArgs,
        sample: Option<lingrep_core::execution::CorpusSample>,
    ) -> Result<Self, CliError> {
        if let Some(key) = args
            .by_metadata
            .as_ref()
            .filter(|key| key.strip_prefix("@document.").is_none_or(str::is_empty))
        {
            return Err(CliError::InvalidArgs(format!(
                "summarize --by-metadata accepts only @document.KEY, not {key}"
            )));
        }
        if args.write_table.is_some()
            && (args.selection.document.is_some() || args.catalog.question_pattern.is_some())
        {
            return Err(CliError::InvalidArgs(
                "--write-table requires the whole corpus and catalog. Remove corpus.document and catalog.pattern from the question."
                    .to_owned(),
            ));
        }
        if args.write_table.is_some() && (args.selection.clause.is_some() || sample.is_some()) {
            return Err(CliError::InvalidArgs(
                "--write-table counts the whole corpus; it does not accept --where or --sample"
                    .to_owned(),
            ));
        }
        if let Some(key) = args
            .source_metadata
            .iter()
            .find(|key| !key.starts_with("@document."))
        {
            return Err(CliError::InvalidArgs(format!(
                "summarize --source-metadata accepts only @document.KEY, not {key}"
            )));
        }
        let metadata_projection = if args.source_metadata.is_empty() {
            None
        } else {
            Some(
                lingrep_core::corpus::SourceMetadataProjection::new(args.source_metadata.clone())
                    .map_err(|error| CliError::InvalidArgs(error.to_string()))?,
            )
        };
        if let Some(path) = args.write_table.as_deref() {
            if args.input.corpus.is_none() && !args.cache.cache {
                return Err(CliError::InvalidArgs(
                    "--write-table requires a prepared corpus: pass --corpus or --cache".to_owned(),
                ));
            }
            lingrep_corpus::CountTableWriter::check_destination(path)
                .map_err(|error| CliError::from(error).at_path(path))?;
            return Ok(Self::WriteTable { path });
        }
        if args.by_document {
            Ok(Self::ByDocument {
                metadata_projection,
            })
        } else if args.by_section {
            Ok(Self::BySection)
        } else if let Some(key) = args.by_metadata.as_deref() {
            Ok(Self::ByMetadata { key })
        } else {
            Ok(Self::Corpus)
        }
    }

    fn require_prepared_corpus(
        &self,
        selected_corpus: Option<&std::path::Path>,
    ) -> Result<(), CliError> {
        if selected_corpus.is_some() {
            return Ok(());
        }
        let flag = match self {
            Self::BySection => "--by-section",
            Self::WriteTable { .. } => "--write-table",
            Self::ByMetadata { .. } => "--by-metadata",
            Self::Corpus | Self::ByDocument { .. } => return Ok(()),
        };
        Err(CliError::InvalidArgs(format!(
            "{flag} requires a prepared corpus: pass --corpus or --cache"
        )))
    }

    fn metadata_projection(&self) -> Option<&lingrep_core::corpus::SourceMetadataProjection> {
        match self {
            Self::ByDocument {
                metadata_projection,
            } => metadata_projection.as_ref(),
            Self::Corpus | Self::BySection | Self::ByMetadata { .. } | Self::WriteTable { .. } => {
                None
            }
        }
    }

    fn sentence_visits(&self) -> SentenceVisits {
        match self {
            Self::Corpus => SentenceVisits::Candidates,
            Self::ByDocument { .. }
            | Self::BySection
            | Self::ByMetadata { .. }
            | Self::WriteTable { .. } => SentenceVisits::All,
        }
    }

    fn needs_provenance(&self) -> bool {
        matches!(self, Self::BySection | Self::ByMetadata { .. })
    }

    fn is_by_document(&self) -> bool {
        matches!(self, Self::ByDocument { .. })
    }

    fn writes_table(&self) -> bool {
        matches!(self, Self::WriteTable { .. })
    }

    fn extra_tally_count(&self) -> usize {
        usize::from(matches!(self, Self::BySection | Self::ByMetadata { .. }))
    }
}

enum PreparedSummarizeMode<'a> {
    Corpus,
    ByDocument,
    BySection(Vec<(String, RoaringTreemap)>),
    ByMetadata {
        key: &'a str,
        documents: Vec<(u64, std::ops::Range<u64>, Vec<String>)>,
    },
    WriteTable {
        path: &'a std::path::Path,
    },
}

impl<'a> PreparedSummarizeMode<'a> {
    fn prepare(
        mode: &SummarizeMode<'a>,
        provenance: Option<&lingrep_corpus::BlockingProvenance>,
    ) -> Result<Self, CliError> {
        match mode {
            SummarizeMode::Corpus => Ok(Self::Corpus),
            SummarizeMode::ByDocument { .. } => Ok(Self::ByDocument),
            SummarizeMode::BySection => {
                let reader = provenance
                    .expect("a prepared query opens provenance for --by-section and --by-metadata");
                Ok(Self::BySection(section_labels(reader)?))
            }
            SummarizeMode::ByMetadata { key } => {
                let reader = provenance
                    .expect("a prepared query opens provenance for --by-section and --by-metadata");
                Ok(Self::ByMetadata {
                    key,
                    documents: document_values(reader, key)?,
                })
            }
            SummarizeMode::WriteTable { path } => Ok(Self::WriteTable { path }),
        }
    }
}

enum SpanGrouping<'a> {
    Policy,
    BySpan { kind: &'a str, observed: bool },
}

impl<'a> SpanGrouping<'a> {
    fn new(kind: Option<&'a str>) -> Self {
        match kind {
            Some(kind) => Self::BySpan {
                kind,
                observed: false,
            },
            None => Self::Policy,
        }
    }

    fn kind(&self) -> Option<&'a str> {
        match self {
            Self::Policy => None,
            Self::BySpan { kind, .. } => Some(kind),
        }
    }

    fn observe(&mut self, sentence: &dyn lingrep_core::token_match::TokenSequence) {
        if let Self::BySpan { kind, observed } = self
            && !*observed
        {
            *observed = sentence.spans().iter().any(|span| span.kind == *kind);
        }
    }

    fn mark_observed(&mut self) {
        if let Self::BySpan { observed, .. } = self {
            *observed = true;
        }
    }

    fn notice_state(&self) -> Option<(&'a str, bool)> {
        match self {
            Self::Policy => None,
            Self::BySpan { kind, observed } => Some((kind, *observed)),
        }
    }
}

enum SummaryAccumulator<'a> {
    Windows(WindowTally),
    Corpus(SummaryAggregator),
    ByDocument {
        aggregation: SummaryAggregator,
        documents: DocumentTallies,
    },
    BySection {
        aggregation: SummaryAggregator,
        sections: SectionTally,
    },
    ByMetadata {
        aggregation: SummaryAggregator,
        metadata_values: MetadataValueTally,
    },
    WriteTable {
        path: &'a std::path::Path,
        aggregation: SummaryAggregator,
        documents: BTreeMap<u64, DocumentTally>,
    },
}

impl SummaryAccumulator<'_> {
    fn temp_budget(&self) -> Option<Arc<lingrep_core::spill::TempBudget>> {
        match self {
            Self::Windows(_) => None,
            Self::Corpus(aggregation)
            | Self::ByDocument { aggregation, .. }
            | Self::BySection { aggregation, .. }
            | Self::ByMetadata { aggregation, .. }
            | Self::WriteTable { aggregation, .. } => Some(aggregation.temp_budget()),
        }
    }

    fn is_windows(&self) -> bool {
        matches!(self, Self::Windows(_))
    }

    fn observes_slots(&self) -> bool {
        matches!(self, Self::BySection { .. } | Self::ByMetadata { .. })
    }

    fn partition(
        &self,
        pattern_ordinal: u64,
        location: &lingrep_core::execution::SentenceLocation,
    ) -> SummaryPartition {
        match self {
            Self::ByDocument { .. } => {
                SummaryPartition::document(pattern_ordinal, location.document_ordinal)
            }
            Self::WriteTable { .. } => SummaryPartition::sentence(
                pattern_ordinal,
                location.document_ordinal,
                location.corpus_sentence_ordinal,
            ),
            Self::Windows(_)
            | Self::Corpus(_)
            | Self::BySection { .. }
            | Self::ByMetadata { .. } => SummaryPartition::pattern(pattern_ordinal),
        }
    }

    fn aggregator_mut(&mut self) -> Result<&mut SummaryAggregator, ExecutionError> {
        match self {
            Self::Windows(_) => Err(ExecutionError::Sink(
                "summary counts token windows, not matches".into(),
            )),
            Self::Corpus(aggregation)
            | Self::ByDocument { aggregation, .. }
            | Self::BySection { aggregation, .. }
            | Self::ByMetadata { aggregation, .. }
            | Self::WriteTable { aggregation, .. } => Ok(aggregation),
        }
    }
}

enum RowExtras<'b> {
    None,
    Documents(FinalizedDocumentTallies),
    Sections(Box<crate::summary::SectionRecords<'b>>),
    MetadataValues(Box<crate::summary::MetadataValueRecords<'b>>),
}

enum FinalizedSummarizeOutput<'a, 'b> {
    Windows(crate::window_summary::FinalizedWindows),
    Rows {
        finalized: crate::summary::FinalizedSummary,
        extras: RowExtras<'b>,
    },
    Table {
        path: &'a std::path::Path,
        staged: lingrep_corpus::StagedCountTable,
        peak_temp_bytes: u64,
    },
}

impl FinalizedSummarizeOutput<'_, '_> {
    fn peak_temp_bytes(&self) -> u64 {
        match self {
            Self::Windows(windows) => windows.peak_temp_bytes(),
            Self::Rows { finalized, .. } => finalized.peak_temp_bytes(),
            Self::Table {
                peak_temp_bytes, ..
            } => *peak_temp_bytes,
        }
    }
}

fn published_pattern_ordinals(
    policy: &CatalogPolicy,
    descriptors: &[AuthoredDefinition],
) -> BTreeMap<String, u64> {
    policy
        .published_entries(
            descriptors
                .iter()
                .map(|descriptor| (descriptor.name.as_str(), descriptor.catalog_ordinal)),
        )
        .map(|(name, ordinal)| (name.to_owned(), ordinal))
        .collect()
}

fn pattern_metadata_projection(
    args: &SummarizeArgs,
    policy: &CatalogPolicy,
    descriptors: &[AuthoredDefinition],
) -> Result<MetadataProjection, CliError> {
    let selection = PatternMetadataSelection::parse(
        args.pattern_filter.as_deref(),
        args.group_patterns_by.as_deref(),
    )
    .map_err(CliError::InvalidArgs)?;
    let patterns = lingrep_core::fsm::metadata_projection::coalesce_metadata(
        descriptors.iter().map(|descriptor| MetadataPattern {
            ordinal: descriptor.catalog_ordinal,
            name: policy.published_name(descriptor.name.as_str()).to_owned(),
            strings: descriptor
                .metadata
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(key, value)| {
                    value.as_str().map(|value| (key.clone(), value.to_owned()))
                })
                .collect(),
            ambiguous: BTreeSet::new(),
        }),
    );
    selection
        .project(&patterns)
        .map_err(|error| CliError::InvalidArgs(error.to_string()))
}

/// Whether a group can key on surface text: `--by-span`, or a multi-token
/// definition with no declared key.
fn needs_surface_offsets(args: &SummarizeArgs, compiled: &CompileOutput) -> bool {
    let policy = compiled.matcher.catalog_policy();
    let single_tokens: BTreeSet<_> = compiled
        .analysis
        .single_token_definitions()
        .iter()
        .collect();
    args.by_span.is_some()
        || compiled.matcher.patterns().keys().any(|name| {
            !single_tokens.contains(name)
                && policy.get(name).is_none_or(|entry| entry.key.is_empty())
        })
}

fn window_plan(
    args: &SummarizeArgs,
    prepared_mode: &PreparedSummarizeMode<'_>,
    compiled: &CompileOutput,
    pattern_ordinals: &BTreeMap<String, u64>,
) -> Option<WindowPlan> {
    if args.by_span.is_some()
        || args.by_token_width
        || args.grouping_coverage
        || args.trace_policy.is_some()
        || !matches!(prepared_mode, PreparedSummarizeMode::Corpus)
    {
        return None;
    }
    WindowPlan::new(&compiled.matcher.token_windows()?, pattern_ordinals)
}

fn summary_accumulator<'a>(
    prepared_mode: PreparedSummarizeMode<'a>,
    window_plan: Option<WindowPlan>,
    layout: SpillLayout,
    config: &ExecutionCliConfig,
) -> Result<SummaryAccumulator<'a>, CliError> {
    if let (PreparedSummarizeMode::Corpus, Some(plan)) = (&prepared_mode, window_plan) {
        return Ok(SummaryAccumulator::Windows(plan.tally(
            Arc::new(TempBudget::new(config.max_temp_bytes)),
            layout.merge_fan_in,
        )));
    }
    let aggregation = match &prepared_mode {
        PreparedSummarizeMode::WriteTable { path } => {
            SummaryAggregator::for_count_table(config.max_temp_bytes, layout, path)
        }
        _ => {
            SummaryAggregator::new(config.max_temp_bytes, layout).map_err(CliError::Aggregation)?
        }
    };
    Ok(match prepared_mode {
        PreparedSummarizeMode::Corpus => SummaryAccumulator::Corpus(aggregation),
        PreparedSummarizeMode::ByDocument => SummaryAccumulator::ByDocument {
            documents: DocumentTallies::new(aggregation.temp_budget()),
            aggregation,
        },
        PreparedSummarizeMode::BySection(labels) => SummaryAccumulator::BySection {
            sections: SectionTally::new(labels, layout.merge_fan_in, aggregation.temp_budget())
                .map_err(CliError::Aggregation)?,
            aggregation,
        },
        PreparedSummarizeMode::ByMetadata { key, documents } => SummaryAccumulator::ByMetadata {
            metadata_values: MetadataValueTally::new(
                key.to_owned(),
                documents
                    .into_iter()
                    .map(|(_, range, values)| (range, values)),
                layout.merge_fan_in,
                aggregation.temp_budget(),
            )
            .map_err(CliError::Aggregation)?,
            aggregation,
        },
        PreparedSummarizeMode::WriteTable { path } => SummaryAccumulator::WriteTable {
            path,
            aggregation,
            documents: BTreeMap::new(),
        },
    })
}

/// The inputs a `--write-table` finalization adds to the accumulated counts.
struct TableContext<'a> {
    catalog_fingerprint: String,
    pattern_ordinals: &'a BTreeMap<String, u64>,
    pool: Arc<rayon::ThreadPool>,
    terminal: &'a TerminalArbiter,
}

/// `None` when cancellation interrupted a table write.
fn finalize_summary<'a, 'b>(
    accumulator: SummaryAccumulator<'a>,
    complete_corpus: &crate::protocol::query::CompleteCorpus,
    published: &[u64],
    pattern_names: &'b [&'b str],
    top: Option<u64>,
    table: TableContext<'_>,
) -> Result<Option<FinalizedSummarizeOutput<'a, 'b>>, CliError> {
    let finalized = match accumulator {
        SummaryAccumulator::Windows(windows) => FinalizedSummarizeOutput::Windows(
            windows
                .finalize(&table.pool, top)
                .map_err(CliError::Aggregation)?,
        ),
        SummaryAccumulator::Corpus(aggregation) => FinalizedSummarizeOutput::Rows {
            finalized: aggregation.finalize().map_err(CliError::Aggregation)?,
            extras: RowExtras::None,
        },
        SummaryAccumulator::ByDocument {
            aggregation,
            documents,
        } => {
            let finalized = aggregation.finalize().map_err(CliError::Aggregation)?;
            FinalizedSummarizeOutput::Rows {
                finalized,
                extras: RowExtras::Documents(documents.finish().map_err(CliError::Aggregation)?),
            }
        }
        SummaryAccumulator::BySection {
            aggregation,
            sections,
        } => {
            let finalized = aggregation.finalize().map_err(CliError::Aggregation)?;
            FinalizedSummarizeOutput::Rows {
                finalized,
                extras: RowExtras::Sections(Box::new(
                    sections
                        .into_records(published, pattern_names)
                        .map_err(CliError::Aggregation)?,
                )),
            }
        }
        SummaryAccumulator::ByMetadata {
            aggregation,
            metadata_values,
        } => {
            let finalized = aggregation.finalize().map_err(CliError::Aggregation)?;
            FinalizedSummarizeOutput::Rows {
                finalized,
                extras: RowExtras::MetadataValues(Box::new(
                    metadata_values
                        .into_records(published, pattern_names)
                        .map_err(CliError::Aggregation)?,
                )),
            }
        }
        SummaryAccumulator::WriteTable {
            path,
            aggregation,
            documents,
        } => {
            let crate::protocol::query::CompleteCorpus::Prepared {
                analysis_identity, ..
            } = complete_corpus
            else {
                return Err(CliError::InvalidArgs(
                    "--write-table requires a prepared corpus".to_owned(),
                ));
            };
            let analysis_identity = lingrep_core::digest::decode_digest(analysis_identity)
                .map(lingrep_corpus::AnalysisIdentity::from_bytes)
                .ok_or_else(|| {
                    CliError::Corpus(format!(
                        "prepared corpus analysis identity {analysis_identity} is not 64 \
                         lowercase hex digits"
                    ))
                })?;
            let key = lingrep_corpus::CountTableKey {
                analysis_identity,
                catalog_fingerprint: table.catalog_fingerprint,
                matcher_revision: lingrep_core::fsm::MATCHER_SEMANTICS_IDENTITY.to_owned(),
            };
            match write_count_table(
                path,
                key,
                aggregation,
                documents,
                table.pattern_ordinals,
                pattern_names,
                table.pool,
                table.terminal.cancellation(),
            ) {
                Ok((staged, peak_temp_bytes)) => FinalizedSummarizeOutput::Table {
                    path,
                    staged,
                    peak_temp_bytes,
                },
                Err(_) if table.terminal.cancellation().is_cancelled() => return Ok(None),
                Err(error) => return Err(error),
            }
        }
    };
    Ok(Some(finalized))
}

/// Replaces a section's per-pattern rows with the `--group-patterns-by` groups.
fn section_pattern_metadata(
    section: &mut crate::protocol::query::SectionData,
    projection: &MetadataProjection,
    pattern_names: &[&str],
    selection: crate::protocol::query::PatternMetadataRequest,
) {
    let mut groups = Vec::new();
    if selection.group_by.is_some() {
        let by_name = section
            .patterns
            .iter()
            .map(|pattern| (pattern.pattern.as_str(), pattern))
            .collect::<BTreeMap<_, _>>();
        groups = projection
            .rows
            .iter()
            .map(|row| {
                let names = row
                    .members
                    .iter()
                    .map(|ordinal| pattern_names[*ordinal as usize])
                    .collect::<BTreeSet<_>>();
                let members = names
                    .iter()
                    .filter_map(|name| by_name.get(name))
                    .collect::<Vec<_>>();
                crate::protocol::query::SectionPatternGroup {
                    value: row.name.clone(),
                    patterns: names.into_iter().map(str::to_owned).collect(),
                    matches: members.iter().map(|pattern| pattern.matches).sum(),
                    pattern_sentences: members
                        .iter()
                        .map(|pattern| pattern.sentences_matched)
                        .sum(),
                }
            })
            .collect();
        groups.sort_by(|left, right| {
            right
                .pattern_sentences
                .cmp(&left.pattern_sentences)
                .then_with(|| left.value.cmp(&right.value))
        });
        section.patterns.clear();
    }
    section.pattern_metadata =
        Some(crate::protocol::query::SectionPatternMetadata { selection, groups });
}

/// The per-run values the `document`, `section` and `metadata_value` records read.
struct ExtrasContext<'a> {
    pattern_names: &'a [&'a str],
    grouping_coverage: Option<crate::summary::GroupingCoverageRows>,
    projection: &'a MetadataProjection,
    pattern_request: Option<&'a crate::protocol::query::PatternMetadataRequest>,
}

fn publish_row_extras<W: Write>(
    extras: RowExtras<'_>,
    mut context: ExtrasContext<'_>,
    writer: &mut W,
    scratch: &mut Vec<u8>,
) -> Result<(), CliError> {
    let mut write = |event| {
        write_jsonl_buffered(&mut *writer, scratch, &QueryEnvelope::new(event))
            .map_err(execution_output_error)
    };
    match extras {
        RowExtras::None => {}
        RowExtras::Documents(mut documents) => {
            while let Some((ordinal, tally)) = documents.next().map_err(CliError::Aggregation)? {
                write(QueryEvent::Document(DocumentData {
                    grouping_coverage: context
                        .grouping_coverage
                        .as_mut()
                        .map(|coverage| {
                            coverage.take_partition(Some(ordinal), context.pattern_names)
                        })
                        .transpose()
                        .map_err(CliError::Aggregation)?,
                    document: ordinal,
                    source_name: tally.source_name.to_string(),
                    sentences_admitted: tally.sentences,
                    tokens_admitted: tally.tokens,
                    source_metadata: tally.source_metadata,
                }))?;
            }
        }
        RowExtras::Sections(mut sections) => {
            while let Some(mut section) = sections.next_record().map_err(CliError::Aggregation)? {
                if let Some(request) = context.pattern_request {
                    section_pattern_metadata(
                        &mut section,
                        context.projection,
                        context.pattern_names,
                        request.clone(),
                    );
                }
                write(QueryEvent::Section(section))?;
            }
        }
        RowExtras::MetadataValues(mut values) => {
            while let Some(value) = values.next_record().map_err(CliError::Aggregation)? {
                write(QueryEvent::MetadataValue(value))?;
            }
        }
    }
    Ok(())
}

fn publish_finalized<W: Write>(
    finalized_output: FinalizedSummarizeOutput<'_, '_>,
    extras_context: ExtrasContext<'_>,
    complete: QueryComplete,
    top: Option<u64>,
    event_writer: &mut SummaryOutput<'_, W>,
) -> Result<(), CliError> {
    let pattern_names = extras_context.pattern_names;
    match finalized_output {
        FinalizedSummarizeOutput::Windows(mut windows) => {
            publish_summary_rows_and_complete(
                &mut windows,
                top,
                pattern_names,
                complete,
                event_writer,
            )?;
        }
        FinalizedSummarizeOutput::Rows {
            mut finalized,
            extras,
        } => {
            publish_row_extras(
                extras,
                extras_context,
                event_writer.writer,
                event_writer.scratch,
            )?;
            publish_summary_rows_and_complete(
                &mut finalized,
                top,
                pattern_names,
                complete,
                event_writer,
            )?;
        }
        FinalizedSummarizeOutput::Table { path, staged, .. } => {
            let stats = staged
                .publish()
                .map_err(|error| CliError::from(error).at_path(path))?;
            if event_writer.output == OutputMode::Human {
                writeln!(
                    event_writer.writer,
                    "wrote count table {}: {} entries, {} document pairs, {} bytes",
                    sanitize_terminal(&path.display().to_string()),
                    stats.entries,
                    stats.pairs,
                    stats.bytes
                )
                .map_err(execution_output_io)?;
            }
            event_writer.write_complete(&complete)?;
        }
    }
    Ok(())
}

fn open_accumulation<'a>(
    args: &SummarizeArgs,
    mode: &SummarizeMode<'_>,
    prepared_mode: PreparedSummarizeMode<'a>,
    window_plan: Option<WindowPlan>,
    selected_patterns: &BTreeSet<u64>,
    config: &ExecutionCliConfig,
    run_id: &str,
) -> Result<(SummaryAccumulator<'a>, Option<GroupingTally>), CliError> {
    let tallies = mode.extra_tally_count() + usize::from(args.grouping_coverage);
    let layout = fit_spill_layout(
        SpillLayout::new(config.workers.clamp(1, 8)),
        tallies,
        window_plan.is_some(),
        mode.writes_table(),
        mode.is_by_document(),
        config,
        run_id,
    )?;
    let accumulator = summary_accumulator(prepared_mode, window_plan, layout, config)?;
    let grouping_coverage = args
        .grouping_coverage
        .then(|| {
            let budget = accumulator
                .temp_budget()
                .expect("grouping coverage disables the window fast path");
            GroupingTally::new(
                selected_patterns.iter().copied(),
                mode.is_by_document(),
                layout.merge_fan_in,
                budget,
            )
        })
        .transpose()
        .map_err(CliError::Aggregation)?;
    Ok((accumulator, grouping_coverage))
}

pub fn run(
    args: &SummarizeArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    if args.policy_drops && output != OutputMode::Jsonl {
        return Err(CliError::InvalidArgs(
            "--policy-drops requires --json".into(),
        ));
    }
    if let Some(path) = &args.match_set {
        return super::match_set::summarize(path, args, config, terminal, output);
    }
    let top = resolve_summary_top(output, args.top);
    let started = Instant::now();
    let catalog = load_and_compile_with_vectors(
        &args.catalog.catalog_input()?,
        args.vectors.as_deref(),
        args.overlaps.into(),
    )?;
    write_vectors_notice(&catalog, config)?;
    let word_vectors = super::query_support::word_vectors_report(&catalog);
    let descriptors = catalog.authored_definitions()?;
    let catalog_fingerprint = catalog.fingerprint.clone();
    let mut compiled = catalog.output;
    compiled.matcher = compiled.matcher.with_overlaps(args.overlaps.into());
    let catalog_policy = compiled.matcher.catalog_policy();
    let pattern_ordinals = published_pattern_ordinals(catalog_policy, &descriptors);

    if let Some(size) = args.by_window {
        return super::window_counts::run(
            args,
            config,
            terminal,
            size,
            &compiled,
            catalog_fingerprint,
            pattern_ordinals.into_keys().collect(),
        );
    }

    // Project `surface` for `--by surface` when the schema includes it.
    let projected_attributes = projection_keys(
        cached_run_attributes(&compiled.matcher),
        [attribute_key("surface")],
    );
    let pattern_projection = pattern_metadata_projection(args, catalog_policy, &descriptors)?;

    // Parsed before any input is opened: a clause is authored text, so a bad
    // one is a usage error rather than a run that reads a corpus and fails.
    let scope_clause = parse_scope(args.selection.clause.as_deref())?;
    let sample = super::query_support::resolve_query_sample(
        &args.sample,
        args.cache.cache,
        output,
        QueryMode::Summarize,
    )?;

    let mode = SummarizeMode::parse(args, sample)?;

    let Some(resolved_corpus) = crate::corpus_mode::resolve_matching(
        &args.input,
        &args.cache,
        &compiled.matcher,
        config,
        terminal,
        output,
    )?
    else {
        return Ok(CommandOutcome::Cancelled);
    };
    let selected_corpus = resolved_corpus.corpus.as_deref();
    mode.require_prepared_corpus(selected_corpus)?;
    let session = MatchingQuerySession::open(
        MatchingQuerySpec {
            input: &args.input,
            selected_corpus,
            compiled: &compiled,
            projection: QueryProjection {
                selected: &projected_attributes,
                additional: &[],
                all: false,
            },
            scope_clause: scope_clause.as_ref(),
            document: args.selection.document,
            exclude_sentences: args.exclude_sentences.as_deref(),
            profile: SourceProfile::Matching(QueryMode::Summarize),
            char_offsets: needs_surface_offsets(args, &compiled),
            metadata_projection: mode.metadata_projection().cloned(),
            sampling: QuerySampling::new(sample, args.sample.blocks),
            sentence_visits: mode.sentence_visits(),
            needs_provenance: mode.needs_provenance(),
        },
        config,
        terminal,
    )?;
    let pool = Arc::clone(&session.pool);
    let prepared_mode = PreparedSummarizeMode::prepare(&mode, session.provenance.as_deref())?;
    let run_id = session.run_id.clone();
    session.scope.warn_before_run(
        scope_clause.as_ref(),
        &args.input.markdown.self_label_no_ops(),
        config,
        &run_id,
    )?;
    let pattern_request =
        (args.pattern_filter.is_some() || args.group_patterns_by.is_some()).then(|| {
            crate::protocol::query::PatternMetadataRequest {
                filter: args.pattern_filter.clone(),
                group_by: args.group_patterns_by.clone(),
                omitted_patterns: pattern_projection.omitted as u64,
            }
        });
    let run = QueryEnvelope::new(QueryEvent::Run(Box::new(query_run(
        &session,
        config,
        QueryRunFields {
            mode: QueryMode::Summarize,
            selection: crate::protocol::query::QuerySelection {
                document: args.selection.document,
                pattern: args.catalog.question_pattern.clone(),
                raw_matches: false,
                ..Default::default()
            },
            catalog_fingerprint: catalog_fingerprint.clone(),
            definition_count: descriptors.len(),
            word_vectors,
            overlaps: args.overlaps,
            sample,
            pattern_metadata: pattern_request.clone(),
            // `summarize` publishes counts, never token evidence.
            published_attributes: Vec::new(),
            published_source_metadata: mode
                .metadata_projection()
                .map_or_else(Vec::new, |projection| projection.keys().to_vec()),
            // Grouped output carries no span, so there is nowhere to put an offset.
            char_offsets: false,
            requested_context: 0,
            requested_limit: None,
            requested_top: top,
            by_span: args.by_span.clone(),
        },
    ))));

    with_run_id(run_id.clone(), || {
        let stdout = io::stdout();
        let mut writer = io::BufWriter::with_capacity(256 * 1024, stdout.lock());
        let mut scratch = Vec::new();
        if output == OutputMode::Jsonl {
            publish_run_and_definitions(&mut writer, &run, &descriptors)?;
        }

        let window_plan = window_plan(args, &prepared_mode, &compiled, &pattern_ordinals);
        let (accumulator, grouping_coverage) = open_accumulation(
            args,
            &mode,
            prepared_mode,
            window_plan,
            &pattern_projection.selected,
            config,
            &run_id,
        )?;
        let mut sink = SummarySink {
            span_grouping: SpanGrouping::new(args.by_span.as_deref()),
            by_token_width: args.by_token_width,
            grouping_coverage,
            accumulator,
            pattern_ordinals: &pattern_ordinals,
            selected_patterns: pattern_request
                .is_some()
                .then_some(&pattern_projection.selected),
            policy: compiled.matcher.catalog_policy(),
            records_unkeyed: 0,
            definition_hits: (output == OutputMode::Jsonl).then(DefinitionHits::default),
            longest_window_sentence: 0,
        };
        let presentation_progress = PresentationProgress::stderr(
            &config.stderr,
            config.progress,
            output,
            ResultDelivery::Deferred,
        );
        // `summarize` has no `--raw-matches`: a summary of the raw stream
        // would count records the catalog does not publish.
        let outcome = match execute_summary_session(
            session,
            publication(PolicySelection::Apply, args.trace_policy)
                .with_policy_drops(args.policy_drops),
            config,
            terminal,
            &mut sink,
            &mut match_progress(presentation_progress.clone()),
        ) {
            Ok(outcome) => outcome,
            Err(ExecutionError::SinkIo(error)) => return Err(CliError::Aggregation(error)),
            Err(error) => return Err(error.into()),
        };
        let completed = match outcome {
            MatchingRunOutcome::Completed(completed) => *completed,
            MatchingRunOutcome::Cancelled => return Ok(CommandOutcome::Cancelled),
        };
        presentation_progress.finish();
        completed.metrics.write_post_run_notices(
            &compiled,
            config,
            false,
            sink.span_grouping.notice_state(),
            args.trace_policy.is_some(),
        )?;
        let SummarySink {
            grouping_coverage,
            accumulator,
            records_unkeyed,
            definition_hits,
            longest_window_sentence,
            ..
        } = sink;
        let definition_coverage = definition_hits.map(|mut hits| {
            if longest_window_sentence > 0
                && let Some(windows) = compiled.matcher.token_windows()
            {
                for window in windows {
                    if window.width <= longest_window_sentence {
                        hits.record(&window.name);
                    }
                }
            }
            compiled.definition_coverage(&hits)
        });

        let pattern_names = descriptors
            .iter()
            .map(|descriptor| catalog_policy.published_name(descriptor.name.as_str()))
            .collect::<Vec<_>>();
        let published = pattern_projection
            .selected
            .iter()
            .copied()
            .collect::<Vec<_>>();
        let finished = finish_run(
            terminal,
            || {
                completed.lifecycle.complete(
                    FilesystemCompletion::Full,
                    completed.metrics.source_stats.filesystem_observation(),
                )
            },
            |(complete_corpus, _)| {
                let mut grouping_coverage = grouping_coverage
                    .map(GroupingTally::into_records)
                    .transpose()
                    .map_err(CliError::Aggregation)?;
                let complete_grouping_coverage = grouping_coverage
                    .as_mut()
                    .map(|coverage| coverage.take_partition(None, &pattern_names))
                    .transpose()
                    .map_err(CliError::Aggregation)?;
                let finalized = finalize_summary(
                    accumulator,
                    complete_corpus,
                    &published,
                    &pattern_names,
                    top,
                    TableContext {
                        catalog_fingerprint,
                        pattern_ordinals: &pattern_ordinals,
                        pool: Arc::clone(&pool),
                        terminal,
                    },
                )?;
                Ok(finalized
                    .map(|finalized| (finalized, grouping_coverage, complete_grouping_coverage)))
            },
            || {
                completed
                    .metrics
                    .source_stats
                    .oversized_sentence_omissions()
            },
        )?;
        let (
            (complete_corpus, inventory),
            (finalized_output, grouping_coverage, complete_grouping_coverage),
        ) = match finished {
            Finished::Cancelled => return Ok(CommandOutcome::Cancelled),
            Finished::Publish(finished) => finished,
        };
        let records_unkeyed = match &finalized_output {
            FinalizedSummarizeOutput::Windows(windows) => windows.records_unkeyed(),
            FinalizedSummarizeOutput::Rows { .. } | FinalizedSummarizeOutput::Table { .. } => {
                records_unkeyed
            }
        };
        if let Some(inventory) = inventory
            .as_ref()
            .filter(|stats| stats.alias_documents != 0)
        {
            write_alias_warning(config, &run_id, inventory)?;
        }

        // `summarize` publishes no per-match prefix, so it always runs to
        // completion: its basis is the corpus on both paths.
        let scope_report = completed.metrics.scope.report_after_run(
            scope_clause.as_ref(),
            completed.metrics.source_stats.scope_counts(),
            false,
            config,
            &run_id,
        )?;
        let complete = QueryComplete {
            opportunities: None,
            policy_drops: completed
                .metrics
                .report
                .program_stats
                .policy_drops(catalog_policy),
            definition_coverage,
            grouping_coverage: complete_grouping_coverage,
            retained_matches: None,
            coverage: Coverage::Full,
            corpus: complete_corpus,
            counters: completed.metrics.run_counters(0, records_unkeyed, 0)?,
            elapsed_millis: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
            resources: completed
                .metrics
                .resource_high_water(finalized_output.peak_temp_bytes(), config),
            committed_prefix: None,
            inventory,
            termination: Termination::Eof,
            scope: scope_report,
        };
        publish_finalized(
            finalized_output,
            ExtrasContext {
                pattern_names: &pattern_names,
                grouping_coverage,
                projection: &pattern_projection,
                pattern_request: pattern_request.as_ref(),
            },
            complete,
            top,
            &mut SummaryOutput {
                writer: &mut writer,
                scratch: &mut scratch,
                output,
                pool: &pool,
            },
        )?;
        writer.flush().map_err(execution_output_io)?;
        Ok(CommandOutcome::Success)
    })
}

pub(super) fn publish_match_set(
    scanned: super::match_set::Scanned,
    mut rows: crate::summary::FinalizedSummary,
    top: Option<u64>,
    output: OutputMode,
    config: &ExecutionCliConfig,
) -> Result<(), CliError> {
    let pool = super::query_support::build_worker_pool(config.workers)?;
    let mut run = scanned.run;
    run.mode = QueryMode::Summarize;
    run.run_id = super::query_support::random_id();
    run.requested_context = 0;
    run.char_offsets = false;
    run.requested_top = top;
    let mut complete = scanned.complete;
    complete.counters.offsets_omitted = 0;
    complete.resources.temporary_storage_bytes = rows.peak_temp_bytes();
    let names: Vec<String> = scanned
        .definitions
        .iter()
        .map(|definition| {
            definition
                .metadata
                .get("output_name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(&definition.name)
                .to_owned()
        })
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut writer = BufWriter::new(std::io::stdout().lock());
    if output == OutputMode::Jsonl {
        write_jsonl(&mut writer, &QueryEnvelope::new(QueryEvent::Run(run)))?;
        for definition in scanned.definitions {
            write_jsonl(
                &mut writer,
                &QueryEnvelope::new(QueryEvent::Definition(definition)),
            )?;
        }
    }
    publish_summary_rows_and_complete(
        &mut rows,
        top,
        &names,
        complete,
        &mut SummaryOutput {
            writer: &mut writer,
            scratch: &mut Vec::new(),
            output,
            pool: &pool,
        },
    )?;
    writer.flush().map_err(execution_output_io)?;
    Ok(())
}

pub(super) fn published_group<'r>(
    policy: &CatalogPolicy,
    location: &lingrep_core::execution::SentenceLocation,
    sentence: &dyn lingrep_core::token_match::TokenSequence,
    record: &RecordView<'r>,
) -> Result<Option<AggregationInput<'r>>, ExecutionError> {
    Ok(match record.group_by(policy) {
        None => None,
        Some(GroupBy::Key) => record.key.map(AggregationInput::Key),
        Some(GroupBy::LexicalKey) => record.lexical_key.map(AggregationInput::LexicalKey),
        Some(GroupBy::Unit) => record.unit.map(AggregationInput::Unit),
        Some(GroupBy::Term) => record
            .lexical
            .map(|lexical| AggregationInput::Term(lexical.term.as_str())),
        Some(GroupBy::Surface) => Some(AggregationInput::Surface(surface_group(
            sentence,
            record.start..record.end,
            location,
        )?)),
    })
}

struct SummarySink<'a> {
    definition_hits: Option<DefinitionHits>,
    longest_window_sentence: usize,
    span_grouping: SpanGrouping<'a>,
    by_token_width: bool,
    grouping_coverage: Option<GroupingTally>,
    accumulator: SummaryAccumulator<'a>,
    pattern_ordinals: &'a BTreeMap<String, u64>,
    selected_patterns: Option<&'a BTreeSet<u64>>,
    /// Consulted per record to decide what it groups by.
    policy: &'a CatalogPolicy,
    /// Records whose pattern declares a `key:` that this match could not
    /// satisfy — an alternation branch that skipped the capture.
    ///
    /// Counted rather than folded in under a partial key, which would collide
    /// with some other pattern's complete one, and counted rather than dropped
    /// silently, because a row that vanished without a number is
    /// indistinguishable from one that never matched.
    records_unkeyed: u64,
}

fn section_labels(
    provenance: &lingrep_corpus::BlockingProvenance,
) -> Result<Vec<(String, RoaringTreemap)>, CliError> {
    let (coverage, spans) = provenance.block_on(async {
        let view = provenance.view();
        let coverage = view
            .section_coverage(lingrep_corpus::MAX_SECTION_LABELS)
            .await?;
        let names = coverage
            .iter()
            .map(|entry| entry.label.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        let spans = view.region_spans_for(&names).await?;
        Ok::<_, lingrep_corpus::CorpusError>((coverage, spans))
    })?;
    if coverage.is_empty() {
        return Err(CliError::InvalidArgs(
            "--by-section requires section labels, but this artifact records none".to_owned(),
        ));
    }
    let mut labels = coverage
        .into_iter()
        .map(|entry| (entry.label, RoaringTreemap::new()))
        .collect::<Vec<_>>();
    let position = labels
        .iter()
        .enumerate()
        .map(|(index, (label, _))| (label.clone(), index))
        .collect::<std::collections::HashMap<_, _>>();
    for span in spans {
        if let Some(index) = position.get(&span.label) {
            labels[*index]
                .1
                .insert_range(span.first_sentence..span.end_sentence);
        }
    }
    Ok(labels)
}

#[derive(Serialize, Deserialize)]
struct DocumentTally {
    document_id: u64,
    source_name: std::sync::Arc<str>,
    sentences: u64,
    tokens: u64,
    source_metadata: Option<std::sync::Arc<serde_json::Map<String, serde_json::Value>>>,
}

impl DocumentTally {
    fn new(location: &lingrep_core::execution::SentenceLocation) -> Self {
        Self {
            document_id: location.document_id.get(),
            source_name: Arc::clone(&location.source_name),
            sentences: 0,
            tokens: 0,
            source_metadata: location.source_metadata.clone(),
        }
    }

    fn add_sentence(&mut self, tokens: usize) -> Result<(), ExecutionError> {
        self.sentences = self
            .sentences
            .checked_add(1)
            .ok_or(ExecutionError::ResourceAccounting)?;
        self.tokens = self
            .tokens
            .checked_add(tokens as u64)
            .ok_or(ExecutionError::ResourceAccounting)?;
        Ok(())
    }
}

const DOCUMENT_TALLY_BUFFER_BYTES: usize = 256 * 1024;

struct DocumentTallies {
    current: Option<(u64, DocumentTally)>,
    buffer: Vec<u8>,
    spool: Option<BufWriter<BudgetedWriter<File>>>,
    budget: Arc<TempBudget>,
    records: u64,
}

impl DocumentTallies {
    fn new(budget: Arc<TempBudget>) -> Self {
        Self {
            current: None,
            buffer: Vec::new(),
            spool: None,
            budget,
            records: 0,
        }
    }

    fn observe(
        &mut self,
        location: &lingrep_core::execution::SentenceLocation,
        tokens: usize,
    ) -> Result<(), ExecutionError> {
        let ordinal = location.document_ordinal;
        if let Some((previous, tally)) = self.current.as_mut() {
            if *previous == ordinal {
                return tally.add_sentence(tokens);
            }
            if *previous > ordinal {
                return Err(ExecutionError::Sink(
                    "document ordinals are out of order".into(),
                ));
            }
        }
        self.close_document().map_err(ExecutionError::SinkIo)?;
        let mut tally = DocumentTally::new(location);
        tally.add_sentence(tokens)?;
        self.current = Some((ordinal, tally));
        Ok(())
    }

    fn close_document(&mut self) -> io::Result<()> {
        let Some(record) = self.current.take() else {
            return Ok(());
        };
        rmp_serde::encode::write(&mut self.buffer, &record).map_err(io::Error::other)?;
        self.records += 1;
        if let Some(spool) = self.spool.as_mut() {
            spool.write_all(&self.buffer)?;
            self.buffer.clear();
            return Ok(());
        }
        if self.buffer.len() > DOCUMENT_TALLY_BUFFER_BYTES {
            let mut spool = BufWriter::new(BudgetedWriter::new(
                tempfile::tempfile()?,
                self.budget.reserve(0)?,
            ));
            spool.write_all(&std::mem::take(&mut self.buffer))?;
            self.spool = Some(spool);
        }
        Ok(())
    }

    fn finish(mut self) -> io::Result<FinalizedDocumentTallies> {
        self.close_document()?;
        let (reader, reservation): (Box<dyn Read>, _) = match self.spool {
            Some(spool) => {
                let (mut file, reservation) = spool
                    .into_inner()
                    .map_err(io::IntoInnerError::into_error)?
                    .into_parts();
                file.rewind()?;
                (Box::new(BufReader::new(file)), Some(reservation))
            }
            None => (Box::new(io::Cursor::new(self.buffer)), None),
        };
        Ok(FinalizedDocumentTallies {
            reader,
            remaining: self.records,
            _reservation: reservation,
        })
    }
}

struct FinalizedDocumentTallies {
    reader: Box<dyn Read>,
    remaining: u64,
    _reservation: Option<TempReservation>,
}

impl FinalizedDocumentTallies {
    fn next(&mut self) -> io::Result<Option<(u64, DocumentTally)>> {
        if self.remaining == 0 {
            return Ok(None);
        }
        let record = rmp_serde::from_read(&mut self.reader)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        self.remaining -= 1;
        Ok(Some(record))
    }
}

const COUNT_TABLE_WRITER_FILES: usize = 16;

const RESERVED_FILES: usize = 4;

fn fit_spill_layout(
    requested: SpillLayout,
    tallies: usize,
    windows: bool,
    writes_table: bool,
    document_spool: bool,
    config: &ExecutionCliConfig,
    run_id: &str,
) -> Result<SpillLayout, CliError> {
    let Some(files) = crate::open_files::OpenFiles::current() else {
        return Ok(requested);
    };
    let other_files = RESERVED_FILES
        + usize::from(document_spool)
        + if writes_table {
            COUNT_TABLE_WRITER_FILES
        } else {
            0
        };
    let available = files.available().saturating_sub(other_files);
    let minimum = SpillLayout::MINIMUM;
    let (layout, minimum_files) = if windows {
        // A window merge opens one output alongside its input runs.
        let fan_in = requested.merge_fan_in.min(available.saturating_sub(1));
        (
            (fan_in >= minimum.merge_fan_in).then_some(SpillLayout {
                merge_fan_in: fan_in,
                ..requested
            }),
            minimum.merge_fan_in + 1,
        )
    } else {
        (
            requested.fit(tallies, available),
            minimum.files_open_at_once(tallies),
        )
    };
    let Some(layout) = layout else {
        return Err(CliError::CommandFailure {
            code: FailureCode::Io,
            message: format!(
                "summarize needs at least {} more open files, but the open-file limit is {} \
                 and {} are open; raise the open-file limit",
                minimum_files + other_files,
                files.limit,
                files.open,
            ),
        });
    };
    if layout != requested {
        let plural = |count: usize, noun: &str| {
            format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
        };
        let mut changes = Vec::new();
        if layout.shards != requested.shards {
            changes.push(format!(
                "spills from {} instead of {}",
                plural(layout.shards, "shard"),
                requested.shards
            ));
        }
        if layout.merge_fan_in != requested.merge_fan_in {
            changes.push(format!(
                "merges {} runs at a time instead of {}",
                layout.merge_fan_in, requested.merge_fan_in
            ));
        }
        write_warning(
            &config.stderr,
            config.diagnostic_format,
            DiagnosticStage::Aggregation,
            "open_file_limit",
            format!(
                "the open-file limit is {} and {} files are open, so summarize {}, which may be \
                 slower; raise the open-file limit to restore the defaults",
                files.limit,
                files.open,
                changes.join(" and "),
            ),
            Some(run_id),
            Vec::new(),
        )
        .map_err(CliError::Io)?;
    }
    Ok(layout)
}

#[allow(clippy::too_many_arguments)]
fn write_count_table(
    path: &std::path::Path,
    key: lingrep_corpus::CountTableKey,
    aggregation: SummaryAggregator,
    documents: BTreeMap<u64, DocumentTally>,
    pattern_ordinals: &BTreeMap<String, u64>,
    pattern_names: &[&str],
    pool: Arc<rayon::ThreadPool>,
    cancellation: &lingrep_core::execution::CancellationFlag,
) -> Result<(lingrep_corpus::StagedCountTable, u64), CliError> {
    let table_error = |error| CliError::from(error).at_path(path);
    let mut ordinals = pattern_ordinals.values().copied().collect::<Vec<_>>();
    ordinals.sort_unstable();
    let names = ordinals
        .iter()
        .map(|ordinal| {
            pattern_names
                .get(*ordinal as usize)
                .map(|name| (*name).to_owned())
                .ok_or_else(|| CliError::Corpus("pattern ordinal is out of range".to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let totals = documents
        .values()
        .map(|tally| lingrep_corpus::DocumentTotals {
            document_id: tally.document_id,
            sentences: tally.sentences,
            tokens: tally.tokens,
        })
        .collect::<Vec<_>>();
    let document_index = documents
        .keys()
        .zip(0u32..)
        .map(|(ordinal, index)| (*ordinal, index))
        .collect::<std::collections::HashMap<_, _>>();
    let budget = aggregation.temp_budget();
    let mut finalized = aggregation
        .finalize_by_group(cancellation)
        .map_err(CliError::Aggregation)?;
    let mut writer = lingrep_corpus::CountTableWriter::create(
        path,
        key,
        names,
        finalized.schemas(),
        finalized.values(),
        &totals,
    )
    .map_err(table_error)?
    .with_pool(pool)
    .with_temp_budget(Arc::clone(&budget));
    enum TableVisitError {
        Aggregation(io::Error),
        Table(lingrep_corpus::CountTableError),
    }

    let mut events = 0u64;
    let visited = finalized.visit(|event| {
        events += 1;
        if events.is_multiple_of(1 << 16) && cancellation.is_cancelled() {
            return Err(TableVisitError::Aggregation(io::Error::new(
                io::ErrorKind::Interrupted,
                "count table writing cancelled",
            )));
        }
        let written = match event {
            crate::summary::GroupEvent::Entry {
                pattern_ordinal,
                schema,
                words,
            } => match ordinals.binary_search(&pattern_ordinal) {
                Ok(pattern) => writer.begin_entry(pattern, schema, words),
                Err(_) => {
                    return Err(TableVisitError::Aggregation(io::Error::other(
                        "count for an unpublished pattern",
                    )));
                }
            },
            crate::summary::GroupEvent::Sentence {
                document_ordinal,
                sentence_ordinal,
                count,
            } => match document_index.get(&document_ordinal) {
                Some(document) => writer.add_sentence(*document, sentence_ordinal, count),
                None => {
                    return Err(TableVisitError::Aggregation(io::Error::other(
                        "count for a document with no admitted sentence",
                    )));
                }
            },
        };
        written.map_err(TableVisitError::Table)
    });
    match visited {
        Ok(()) => {}
        Err(VisitError::Visitor(TableVisitError::Table(error))) => return Err(table_error(error)),
        Err(
            VisitError::Visitor(TableVisitError::Aggregation(error)) | VisitError::Storage(error),
        ) => return Err(CliError::Aggregation(error)),
    }
    drop(finalized);
    let staged = writer.finish(cancellation).map_err(table_error)?;
    Ok((staged, budget.peak_used_bytes()))
}

/// Renders one typed group in the human and TSV surfaces.
///
/// Scalar surface and unit groups retain their bare value. A projected key is
/// a compact JSON object whose entries preserve lingrep patterns source order, retain each
/// canonical field name, and remain one TSV cell regardless of key width.
fn aggregation_group_display(group: &AggregationGroup) -> String {
    match group {
        AggregationGroup::Surface(value)
        | AggregationGroup::Unit(value)
        | AggregationGroup::Term(value) => value.clone(),
        AggregationGroup::Key(fields) => serde_json::to_string(&CompactKeyGroup(fields))
            .expect("typed key fields serialize as an ordered object"),
        AggregationGroup::LexicalKey(fields) => {
            serde_json::to_string(&CompactLexicalKeyGroup(fields))
                .expect("typed lexical key fields serialize as an ordered object")
        }
    }
}

fn take_summary_data(pattern: &str, row: &mut SummaryRow) -> SummaryData {
    SummaryData {
        pattern: pattern.to_owned(),
        document: row.partition.document_ordinal(),
        token_width: row.partition.token_width(),
        group: match &mut row.group {
            AggregationGroup::Surface(value) => SummaryGroupData::Surface {
                value: std::mem::take(value),
            },
            AggregationGroup::Unit(value) => SummaryGroupData::Unit {
                value: std::mem::take(value),
            },
            AggregationGroup::Term(value) => SummaryGroupData::Term {
                value: std::mem::take(value),
            },
            AggregationGroup::Key(fields) => SummaryGroupData::Key {
                fields: std::mem::take(fields)
                    .into_iter()
                    .map(|field| ProtocolKeyField::Scalar {
                        name: field.name.into_string(),
                        value: field.value,
                    })
                    .collect(),
            },
            AggregationGroup::LexicalKey(fields) => SummaryGroupData::Key {
                fields: std::mem::take(fields)
                    .into_iter()
                    .map(|field| match field.value {
                        lingrep_core::fsm::LexicalProjectedKeyValue::Scalar(value) => {
                            ProtocolKeyField::Scalar {
                                name: field.name.into_string(),
                                value,
                            }
                        }
                        lingrep_core::fsm::LexicalProjectedKeyValue::Segments(values) => {
                            ProtocolKeyField::List {
                                name: field.name.into_string(),
                                values,
                            }
                        }
                    })
                    .collect(),
            },
        },
        count: row.count,
        rank: row.rank,
    }
}

/// The TSV `group` cell is JSON, but does not repeat query/v2's type labels for
/// every field. `SerializeMap` writes entries in this iterator's source order;
/// duplicate canonical names are already a compile error.
struct CompactKeyGroup<'a>(&'a [lingrep_core::fsm::ProjectedKeyField]);

struct CompactLexicalKeyGroup<'a>(&'a [lingrep_core::fsm::LexicalProjectedKeyField]);

impl Serialize for CompactKeyGroup<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for field in self.0 {
            map.serialize_entry(&field.name, &field.value)?;
        }
        map.end()
    }
}

impl Serialize for CompactLexicalKeyGroup<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for field in self.0 {
            match &field.value {
                lingrep_core::fsm::LexicalProjectedKeyValue::Scalar(value) => {
                    map.serialize_entry(&field.name, value)?
                }
                lingrep_core::fsm::LexicalProjectedKeyValue::Segments(values) => {
                    map.serialize_entry(&field.name, values)?
                }
            }
        }
        map.end()
    }
}

impl SummarySink<'_> {
    fn partition(
        &self,
        pattern_ordinal: u64,
        location: &lingrep_core::execution::SentenceLocation,
        start: usize,
        end: usize,
    ) -> Result<SummaryPartition, ExecutionError> {
        let partition = self.accumulator.partition(pattern_ordinal, location);
        if self.by_token_width {
            partition
                .with_token_width((end - start) as u64)
                .ok_or_else(|| {
                    ExecutionError::Sink("token width requires corpus or document grouping".into())
                })
        } else {
            Ok(partition)
        }
    }

    /// Records one admitted sentence: whether it carries a `--by-span` span,
    /// and its document tally under `--by-document` or `--write-table`.
    fn observe_sentence(
        &mut self,
        location: &lingrep_core::execution::SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
    ) -> Result<(), ExecutionError> {
        self.span_grouping.observe(sentence);
        self.observe_document(location, sentence.len())
    }

    fn observe_document(
        &mut self,
        location: &lingrep_core::execution::SentenceLocation,
        token_count: usize,
    ) -> Result<(), ExecutionError> {
        match &mut self.accumulator {
            SummaryAccumulator::ByDocument { documents, .. } => {
                documents.observe(location, token_count)
            }
            SummaryAccumulator::WriteTable { documents, .. } => documents
                .entry(location.document_ordinal)
                .or_insert_with(|| DocumentTally::new(location))
                .add_sentence(token_count),
            _ => Ok(()),
        }
    }

    fn needs_sentence_locations(&self) -> bool {
        matches!(
            self.accumulator,
            SummaryAccumulator::ByDocument { .. }
                | SummaryAccumulator::WriteTable { .. }
                | SummaryAccumulator::BySection { .. }
                | SummaryAccumulator::ByMetadata { .. }
        )
    }

    fn span_surface(
        kind: &str,
        location: &lingrep_core::execution::SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        start: usize,
        end: usize,
    ) -> Result<Option<String>, ExecutionError> {
        sentence
            .spans()
            .iter()
            .filter(|span| span.kind == kind && span.start <= start && end <= span.end)
            .min_by_key(|span| span.end - span.start)
            .map(|span| surface_group(sentence, span.start..span.end, location))
            .transpose()
    }

    fn grouping<'r>(
        &self,
        location: &lingrep_core::execution::SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        record: RecordView<'r>,
    ) -> Result<Option<AggregationInput<'r>>, ExecutionError> {
        if let Some(kind) = self.span_grouping.kind() {
            return Ok(
                Self::span_surface(kind, location, sentence, record.start, record.end)?
                    .map(AggregationInput::Surface),
            );
        }
        published_group(self.policy, location, sentence, &record)
    }

    fn grouping_owned(
        &self,
        location: &lingrep_core::execution::SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        mut record: PublishedRecord,
    ) -> Result<Option<OwnedAggregationInput>, ExecutionError> {
        if let Some(kind) = self.span_grouping.kind() {
            return Ok(
                Self::span_surface(kind, location, sentence, record.start, record.end)?
                    .map(OwnedAggregationInput::Surface),
            );
        }
        let group_by = RecordView::published(&record).group_by(self.policy);
        Ok(match group_by {
            None => None,
            Some(GroupBy::Key) => record.key.take().map(OwnedAggregationInput::Key),
            Some(GroupBy::LexicalKey) => record
                .lexical_key
                .take()
                .map(OwnedAggregationInput::LexicalKey),
            Some(GroupBy::Unit) => record.unit.take().map(OwnedAggregationInput::Unit),
            Some(GroupBy::Term) => record
                .raw
                .lexical
                .take()
                .map(|lexical| OwnedAggregationInput::Term(lexical.term)),
            Some(GroupBy::Surface) => Some(OwnedAggregationInput::Surface(surface_group(
                sentence,
                record.start..record.end,
                location,
            )?)),
        })
    }

    /// Lowers one sentence's records to routed groups: pattern ordinal, the
    /// owned group, its shard-routing hash, and how many of the sentence's
    /// records share them, all computed off the scan thread so the serial
    /// reduction adds each distinct group once per sentence.
    fn group_owned_records(
        &self,
        location: &lingrep_core::execution::SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        records: Vec<PublishedRecord>,
    ) -> Result<Vec<RoutedGroup>, ExecutionError> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let routed = records
            .into_iter()
            .filter(|record| {
                self.pattern_ordinals
                    .get(record.name.as_str())
                    .is_none_or(|ordinal| {
                        self.selected_patterns
                            .is_none_or(|selected| selected.contains(ordinal))
                    })
            })
            .map(|record| {
                let pattern_ordinal = self
                    .pattern_ordinals
                    .get(record.name.as_str())
                    .copied()
                    .ok_or_else(|| ExecutionError::Sink("unknown summary pattern".into()))?;
                let partition =
                    self.partition(pattern_ordinal, location, record.start, record.end)?;
                let grouped = self
                    .grouping_owned(location, sentence, record)?
                    .map(|group| {
                        let hash = shard_hash(partition, &group);
                        (group, hash)
                    });
                Ok((partition, grouped))
            })
            .collect::<Result<Vec<_>, ExecutionError>>()?;
        Ok(combine_routed_groups(routed))
    }

    fn group_raw_matches(
        &self,
        location: &lingrep_core::execution::SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        matches: Vec<Match>,
    ) -> Result<Vec<RoutedGroup>, ExecutionError> {
        if matches.is_empty() {
            return Ok(Vec::new());
        }
        let mut routed = Vec::with_capacity(matches.len());
        for matched in matches {
            let pattern_ordinal = self
                .pattern_ordinals
                .get(matched.pattern.as_str())
                .copied()
                .ok_or_else(|| ExecutionError::Sink("unknown summary pattern".into()))?;
            if self
                .selected_patterns
                .is_some_and(|selected| !selected.contains(&pattern_ordinal))
            {
                continue;
            }
            let partition =
                self.partition(pattern_ordinal, location, matched.start, matched.end)?;
            let grouped = self
                .grouping(location, sentence, RecordView::raw(&matched))?
                .map(|group| {
                    let owned = match group {
                        AggregationInput::Surface(value) => OwnedAggregationInput::Surface(value),
                        AggregationInput::Unit(value) => {
                            OwnedAggregationInput::Unit(value.to_owned())
                        }
                        AggregationInput::Term(value) => OwnedAggregationInput::Term(value.into()),
                        AggregationInput::Key(fields) => {
                            OwnedAggregationInput::Key(fields.to_vec())
                        }
                        AggregationInput::LexicalKey(fields) => {
                            OwnedAggregationInput::LexicalKey(fields.to_vec())
                        }
                    };
                    let hash = shard_hash(partition, &owned);
                    (owned, hash)
                });
            routed.push((partition, grouped));
        }
        Ok(combine_routed_groups(routed))
    }

    fn observe_slots(
        &mut self,
        location: &lingrep_core::execution::SentenceLocation,
        tokens: usize,
        groups: &[RoutedGroup],
    ) -> Result<(), ExecutionError> {
        self.observe_slot_patterns(
            location,
            tokens,
            groups.iter().flat_map(|(partition, _, records)| {
                std::iter::repeat_n(partition.pattern_ordinal, *records)
            }),
        )
    }

    fn observe_slot_patterns(
        &mut self,
        location: &lingrep_core::execution::SentenceLocation,
        tokens: usize,
        patterns: impl Iterator<Item = u64>,
    ) -> Result<(), ExecutionError> {
        let observed = match &mut self.accumulator {
            SummaryAccumulator::BySection { sections, .. } => sections.observe(
                location.corpus_sentence_ordinal,
                location.document_ordinal,
                tokens,
                patterns,
            ),
            SummaryAccumulator::ByMetadata {
                metadata_values, ..
            } => metadata_values.observe(location.corpus_sentence_ordinal, tokens, patterns),
            SummaryAccumulator::Windows(_)
            | SummaryAccumulator::Corpus(_)
            | SummaryAccumulator::ByDocument { .. }
            | SummaryAccumulator::WriteTable { .. } => return Ok(()),
        };
        observed.map_err(ExecutionError::SinkIo)
    }

    fn observe_grouping(
        &mut self,
        partition: SummaryPartition,
        grouped: bool,
        records: usize,
    ) -> Result<(), ExecutionError> {
        if let Some(coverage) = self.grouping_coverage.as_mut() {
            coverage
                .observe(partition.without_token_width(), grouped, records)
                .map_err(ExecutionError::SinkIo)?;
        }
        Ok(())
    }

    fn add_owned_groups(&mut self, groups: Vec<RoutedGroup>) -> Result<usize, ExecutionError> {
        let mut records_emitted = 0;
        for (partition, grouped, records) in groups {
            records_emitted += records;
            self.observe_grouping(partition, grouped.is_some(), records)?;
            let Some((grouped, hash)) = grouped else {
                self.records_unkeyed += records as u64;
                continue;
            };
            self.accumulator
                .aggregator_mut()?
                .add_owned_prehashed(partition, grouped, hash, records)
                .map_err(ExecutionError::SinkIo)?;
        }
        Ok(records_emitted)
    }

    fn aggregate<'r>(
        &mut self,
        location: &lingrep_core::execution::SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        records: impl Iterator<Item = RecordView<'r>>,
    ) -> Result<SinkControl, ExecutionError> {
        self.observe_sentence(location, sentence)?;
        let mut records_emitted = 0usize;
        let mut matched = Vec::new();
        for record in records {
            if let Some(hits) = &mut self.definition_hits {
                hits.record(record.definition);
            }
            let pattern_ordinal = self
                .pattern_ordinals
                .get(record.pattern)
                .copied()
                .ok_or_else(|| ExecutionError::Sink("unknown summary pattern".into()))?;
            if self
                .selected_patterns
                .is_some_and(|selected| !selected.contains(&pattern_ordinal))
            {
                continue;
            }
            records_emitted += 1;
            if self.accumulator.observes_slots() {
                matched.push(pattern_ordinal);
            }
            let partition = self.partition(pattern_ordinal, location, record.start, record.end)?;
            let grouped = self.grouping(location, sentence, record)?;
            self.observe_grouping(partition, grouped.is_some(), 1)?;
            let Some(grouped) = grouped else {
                self.records_unkeyed += 1;
                continue;
            };
            self.accumulator
                .aggregator_mut()?
                .add(partition, grouped)
                .map_err(ExecutionError::SinkIo)?;
        }
        self.observe_slot_patterns(location, sentence.len(), matched.into_iter())?;
        // Every match is folded into the aggregation; nothing is skipped.
        Ok(SinkControl::Continue { records_emitted })
    }
}

impl MatchSink for SummarySink<'_> {
    type Error = ExecutionError;

    fn wants_parallel_records_partition(&self) -> bool {
        true
    }

    fn counts_token_windows(&self) -> bool {
        self.accumulator.is_windows()
    }

    fn push_windows<V: lingrep_core::token_match::TokenSequence + Sync>(
        &mut self,
        pool: &rayon::ThreadPool,
        _locations: &[lingrep_core::execution::SentenceLocation],
        sentences: &[V],
        cancel: &CancellationFlag,
    ) -> Result<(Vec<SinkControl>, bool), ExecutionError> {
        let SummaryAccumulator::Windows(windows) = &mut self.accumulator else {
            return Err(ExecutionError::Sink(
                "summary does not count token windows".into(),
            ));
        };
        let mut controls = Vec::with_capacity(sentences.len());
        for sentence in sentences {
            if cancel.is_cancelled() {
                return Ok((controls, true));
            }
            if self.definition_hits.is_some() {
                self.longest_window_sentence = self.longest_window_sentence.max(sentence.len());
            }
            let records_emitted = windows
                .push(pool, sentence)
                .map_err(ExecutionError::SinkIo)?;
            controls.push(SinkControl::Continue { records_emitted });
        }
        Ok((controls, false))
    }

    fn push(
        &mut self,
        location: &lingrep_core::execution::SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        self.aggregate(location, sentence, matches.iter().map(RecordView::raw))
    }

    fn push_records(
        &mut self,
        location: &lingrep_core::execution::SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        records: Vec<PublishedRecord>,
    ) -> Result<SinkControl, ExecutionError> {
        self.observe_sentence(location, sentence)?;
        if let Some(hits) = &mut self.definition_hits {
            for record in &records {
                hits.record(&record.raw.pattern);
            }
        }
        let groups = self.group_owned_records(location, sentence, records)?;
        self.observe_slots(location, sentence.len(), &groups)?;
        let records_emitted = self.add_owned_groups(groups)?;
        Ok(SinkControl::Continue { records_emitted })
    }

    fn push_records_partition<V: lingrep_core::token_match::TokenSequence + Sync>(
        &mut self,
        pool: &rayon::ThreadPool,
        locations: &[lingrep_core::execution::SentenceLocation],
        sentences: &[V],
        records: Vec<Vec<PublishedRecord>>,
        cancel: &CancellationFlag,
    ) -> Result<(Vec<SinkControl>, bool), ExecutionError> {
        // Bounded fan-out: at most PARTITION_PUBLICATION_WIDTH concurrent
        // tasks, however wide the shared pool is.
        let chunk = locations
            .len()
            .div_ceil(lingrep_core::execution::PARTITION_PUBLICATION_WIDTH)
            .max(1);
        let grouped = pool.install(|| {
            locations
                .par_chunks(chunk)
                .zip(sentences.par_chunks(chunk))
                .zip(records.into_par_iter().chunks(chunk))
                .map(|((locations, sentences), records)| {
                    let mut hits = self
                        .definition_hits
                        .as_ref()
                        .map(|_| DefinitionHits::default());
                    let groups = locations
                        .iter()
                        .zip(sentences)
                        .zip(records)
                        .map(|((location, sentence), records)| {
                            if let Some(hits) = &mut hits {
                                for record in &records {
                                    hits.record(&record.raw.pattern);
                                }
                            }
                            self.group_owned_records(location, sentence, records)
                        })
                        .collect::<Vec<_>>();
                    (groups, hits)
                })
                .collect::<Vec<_>>()
        });

        // Parallel preparation is speculative. Aggregation, errors, and
        // cancellation remain observable only in corpus order.
        let mut controls = Vec::with_capacity(locations.len());
        let (groups, hits): (Vec<_>, Vec<_>) = grouped.into_iter().unzip();
        if let Some(total) = &mut self.definition_hits {
            for hits in hits.into_iter().flatten() {
                total.merge(hits);
            }
        }
        let groups = groups.into_iter().flatten();
        for ((groups, location), sentence) in groups.zip(locations).zip(sentences) {
            if cancel.is_cancelled() {
                return Ok((controls, true));
            }
            self.observe_sentence(location, sentence)?;
            let groups = groups?;
            self.observe_slots(location, sentence.len(), &groups)?;
            let records_emitted = self.add_owned_groups(groups)?;
            controls.push(SinkControl::Continue { records_emitted });
            if cancel.is_cancelled() {
                return Ok((controls, true));
            }
        }
        Ok((controls, false))
    }
}

struct PreparedSummaryBlock {
    definition_hits: Option<DefinitionHits>,
    sentence_count: usize,
    summary: EvaluatedBlockSummary,
    observed_span_grouping: bool,
    groups: Vec<RoutedGroup>,
    sentence_records: Vec<(lingrep_core::execution::SentenceLocation, usize, usize)>,
}

/// Runs a prepared `summarize` session through worker-local block waves when
/// eligible (decode, match, policy, summary grouping, and block drop on one
/// worker per block), falling back to the general streaming executor otherwise.
fn execute_summary_session<'a>(
    mut session: MatchingQuerySession,
    pub_spec: Publication,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    sink: &mut SummarySink<'a>,
    progress: &mut impl FnMut(ExecutionProgress, &SummarySink<'a>),
) -> Result<MatchingRunOutcome, ExecutionError> {
    let cancel = terminal.cancellation();
    let eligible = !session.has_sentence_sample()
        && !sink.counts_token_windows()
        && session
            .source
            .as_prepared_mut()
            .as_deref()
            .is_some_and(lingrep_corpus::PreparedSentenceSource::supports_block_local_waves)
        && BlockMatcher::new(&session.bound, pub_spec, cancel).is_some();
    if !eligible {
        return session.execute(pub_spec, config, terminal, sink, progress);
    }

    config.limits.validate()?;
    let block_matcher =
        BlockMatcher::new(&session.bound, pub_spec, cancel).expect("checked eligible above");
    let mut report = block_matcher.initial_report();
    let mut max_tokenized_bytes = 0usize;
    let pool = Arc::clone(&session.pool);
    let workers = pool.current_num_threads().max(1);
    const PREPARED_BLOCK_SENTENCES: usize = 256;
    let max_batches =
        if config.limits.max_stage_sentences < PREPARED_BLOCK_SENTENCES || workers <= 1 {
            1
        } else {
            let blocks_per_batch = config.limits.max_stage_sentences / PREPARED_BLOCK_SENTENCES;
            (workers * 2).div_ceil(blocks_per_batch).max(1)
        };
    let needs_locations = sink.needs_sentence_locations();
    let span_grouping_kind = sink.span_grouping.kind();

    loop {
        if cancel.is_cancelled() {
            return Ok(MatchingRunOutcome::Cancelled);
        }
        let budgets: Vec<BatchOutputBudget> = (0..max_batches)
            .map(|_| block_matcher.new_batch_budget())
            .collect();
        let wave = {
            let sink_ref: &SummarySink<'_> = &*sink;
            let prepared = session
                .source
                .as_prepared_mut()
                .expect("checked prepared source above");
            match prepared.run_block_wave(&config.limits, max_batches, &pool, |block| {
                let mut groups = Vec::new();
                let mut definition_hits = sink_ref
                    .definition_hits
                    .as_ref()
                    .map(|_| DefinitionHits::default());
                let mut sentence_records = if needs_locations {
                    Vec::with_capacity(block.sentences.len())
                } else {
                    Vec::new()
                };
                let mut observed_span_grouping = false;
                let summary = block_matcher.evaluate_block(
                    &block.sentences,
                    &budgets[block.batch_index],
                    |idx, sentence, records| -> Result<(), ExecutionError> {
                        if let Some(kind) = span_grouping_kind
                            && !observed_span_grouping
                        {
                            observed_span_grouping =
                                sentence.spans().iter().any(|span| span.kind == kind);
                        }
                        let location = &block.locations[idx];
                        let routed = match records {
                            BlockSentenceRecords::Published(records) => {
                                if let Some(hits) = &mut definition_hits {
                                    for record in &records {
                                        hits.record(&record.raw.pattern);
                                    }
                                }
                                sink_ref.group_owned_records(location, sentence, records)?
                            }
                            BlockSentenceRecords::Raw(matches) => {
                                if let Some(hits) = &mut definition_hits {
                                    for record in &matches {
                                        hits.record(&record.pattern);
                                    }
                                }
                                sink_ref.group_raw_matches(location, sentence, matches)?
                            }
                        };
                        let group_len = routed.len();
                        if !routed.is_empty() {
                            groups.extend(routed);
                        }
                        if needs_locations {
                            sentence_records.push((location.clone(), sentence.len(), group_len));
                        }
                        Ok(())
                    },
                )?;
                Ok(PreparedSummaryBlock {
                    definition_hits,
                    sentence_count: block.sentences.len(),
                    summary,
                    observed_span_grouping,
                    groups,
                    sentence_records,
                })
            }) {
                Ok(Some(wave)) => wave,
                Ok(None) => {
                    if cancel.is_cancelled() {
                        return Ok(MatchingRunOutcome::Cancelled);
                    }
                    break;
                }
                Err(ExecutionError::Matching(BoundExecutionError::Resource(
                    MatchResourceError::Cancelled,
                ))) => return Ok(MatchingRunOutcome::Cancelled),
                Err(error) => return Err(error),
            }
        };

        for batch in wave {
            if cancel.is_cancelled() {
                return Ok(MatchingRunOutcome::Cancelled);
            }
            max_tokenized_bytes = max_tokenized_bytes.max(batch.charged_bytes);
            for prepared_block in batch.blocks {
                if cancel.is_cancelled() {
                    return Ok(MatchingRunOutcome::Cancelled);
                }
                if let (Some(total), Some(hits)) =
                    (&mut sink.definition_hits, prepared_block.definition_hits)
                {
                    total.merge(hits);
                }
                if prepared_block.observed_span_grouping {
                    sink.span_grouping.mark_observed();
                }
                let records_emitted = if prepared_block.sentence_records.is_empty() {
                    sink.add_owned_groups(prepared_block.groups)?
                } else if !sink.accumulator.observes_slots() {
                    for (location, token_count, _) in &prepared_block.sentence_records {
                        sink.observe_document(location, *token_count)?;
                    }
                    sink.add_owned_groups(prepared_block.groups)?
                } else {
                    let mut total_emitted = 0usize;
                    let mut group_iter = prepared_block.groups.into_iter();
                    for (location, token_count, group_len) in prepared_block.sentence_records {
                        if cancel.is_cancelled() {
                            return Ok(MatchingRunOutcome::Cancelled);
                        }
                        sink.observe_document(&location, token_count)?;
                        let sentence_groups: Vec<RoutedGroup> =
                            group_iter.by_ref().take(group_len).collect();
                        sink.observe_slots(&location, token_count, &sentence_groups)?;
                        total_emitted += sink.add_owned_groups(sentence_groups)?;
                    }
                    total_emitted
                };
                report.counts.observe_block(
                    prepared_block.sentence_count,
                    prepared_block.summary.sentences_matched,
                    prepared_block.summary.tokens_scanned,
                    prepared_block.summary.matches_found,
                    records_emitted,
                )?;
                block_matcher.merge_block_summary(&mut report, prepared_block.summary);
            }
            sink.finish_batch()?;
            progress(report.counts, sink);
        }
    }

    if cancel.is_cancelled() {
        return Ok(MatchingRunOutcome::Cancelled);
    }
    Ok(session.into_completed(report, max_tokenized_bytes))
}

/// One sentence's records of one partition and group: the owned group with
/// its shard-routing hash, or `None` for records without a key, and how many
/// records it stands for.
type RoutedGroup = (
    SummaryPartition,
    Option<(OwnedAggregationInput, u64)>,
    usize,
);

/// Merges records that share a partition and group into one entry with their
/// count, in first-occurrence order. Distinct groups therefore reach the
/// aggregator in the order they did record by record, and every count, total
/// and resident-key transition is unchanged.
fn combine_routed_groups(
    records: Vec<(SummaryPartition, Option<(OwnedAggregationInput, u64)>)>,
) -> Vec<RoutedGroup> {
    // Most sentences carry a handful of records. Scanning the combined list
    // costs less than a map, whose first insert allocates in every sentence.
    const LINEAR_SCAN_LIMIT: usize = 32;
    let same = |entry: &RoutedGroup,
                partition: &SummaryPartition,
                grouped: &Option<(OwnedAggregationInput, u64)>| {
        entry.0 == *partition
            && entry.1.as_ref().map(|(_, hash)| hash) == grouped.as_ref().map(|(_, hash)| hash)
            && entry.1.as_ref().map(|(group, _)| group) == grouped.as_ref().map(|(group, _)| group)
    };
    let mut combined: Vec<RoutedGroup> = Vec::with_capacity(records.len());
    if records.len() <= LINEAR_SCAN_LIMIT {
        for (partition, grouped) in records {
            match combined
                .iter_mut()
                .find(|entry| same(entry, &partition, &grouped))
            {
                Some(entry) => entry.2 += 1,
                None => combined.push((partition, grouped, 1)),
            }
        }
        return combined;
    }
    let mut first = rustc_hash::FxHashMap::<(SummaryPartition, Option<u64>), usize>::default();
    for (partition, grouped) in records {
        let key = (partition, grouped.as_ref().map(|(_, hash)| *hash));
        match first.get(&key) {
            Some(&index)
                if combined[index].1.as_ref().map(|(group, _)| group)
                    == grouped.as_ref().map(|(group, _)| group) =>
            {
                combined[index].2 += 1;
                continue;
            }
            // A hash shared by two different groups keeps the later one as
            // its own entry.
            Some(_) => {}
            None => {
                first.insert(key, combined.len());
            }
        }
        combined.push((partition, grouped, 1));
    }
    combined
}

fn write_alias_warning(
    config: &ExecutionCliConfig,
    run_id: &str,
    inventory: &InventoryStats,
) -> Result<(), CliError> {
    let message = format!(
        "aliases are counted as separate logical documents: alias_documents={}, \
         max_target_multiplicity={}, documents={}, distinct_targets={}",
        inventory.alias_documents,
        inventory.max_target_multiplicity,
        inventory.documents,
        inventory.distinct_targets
    );
    write_warning(
        &config.stderr,
        config.diagnostic_format,
        DiagnosticStage::Aggregation,
        "aliased_source_documents",
        message,
        Some(run_id),
        Vec::new(),
    )
    .map_err(CliError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Termination as ProcessTermination, exit_code};
    use crate::protocol::query::CompleteCorpus;
    use crate::protocol::query::{ResourceHighWater, RunCounters};

    /// Records of one sentence merge per partition and group, keep their
    /// first-occurrence order, and never merge two groups that share a hash.
    #[test]
    fn sentence_records_combine_by_partition_and_group() {
        let unit = |value: &str| OwnedAggregationInput::Unit(value.to_owned());
        let first = SummaryPartition::pattern(0);
        let second = SummaryPartition::pattern(1);
        let records = vec![
            (first, Some((unit("a"), 1))),
            (first, Some((unit("b"), 2))),
            (first, None),
            (first, Some((unit("a"), 1))),
            (second, Some((unit("a"), 1))),
            (first, Some((unit("collides"), 1))),
            (first, None),
            (first, Some((unit("a"), 1))),
        ];
        assert_eq!(
            combine_routed_groups(records),
            vec![
                (first, Some((unit("a"), 1)), 3),
                (first, Some((unit("b"), 2)), 1),
                (first, None, 2),
                (second, Some((unit("a"), 1)), 1),
                (first, Some((unit("collides"), 1)), 1),
            ]
        );

        // Past the linear-scan limit the map path must give the same answer.
        let many: Vec<_> = (0..40u64)
            .chain(0..40)
            .chain(std::iter::once(7))
            .map(|value| (first, Some((unit(&value.to_string()), value))))
            .collect();
        let expected: Vec<_> = (0..40u64)
            .map(|value| {
                let count = if value == 7 { 3 } else { 2 };
                (first, Some((unit(&value.to_string()), value)), count)
            })
            .collect();
        assert_eq!(combine_routed_groups(many), expected);
    }

    struct FailAfterLines {
        output: Vec<u8>,
        lines_left: usize,
        rejected_writes: usize,
    }

    impl Write for FailAfterLines {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.lines_left == 0 {
                self.rejected_writes += 1;
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
            let mut end = bytes.len();
            for (index, &byte) in bytes.iter().enumerate() {
                if byte == b'\n' {
                    self.lines_left -= 1;
                    if self.lines_left == 0 {
                        end = index + 1;
                        break;
                    }
                }
            }
            self.output.extend_from_slice(&bytes[..end]);
            Ok(end)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn broken_pipe_on_a_summary_or_completion_keeps_the_written_prefix() {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        for lines in [1, 3] {
            let mut writer = FailAfterLines {
                output: Vec::new(),
                lines_left: lines,
                rejected_writes: 0,
            };
            let error = publish_summary_rows_and_complete(
                &mut finalized_fixture(),
                None,
                &["authored"],
                complete_fixture(),
                &mut SummaryOutput {
                    writer: &mut writer,
                    scratch: &mut Vec::new(),
                    output: OutputMode::Jsonl,
                    pool: &pool,
                },
            )
            .unwrap_err();

            assert_eq!(error.code(), "broken_pipe");
            assert_eq!(error.termination(), ProcessTermination::Failure);
            assert_eq!(exit_code(error.termination()), 1);
            assert_eq!(writer.rejected_writes, 1);
            let envelopes = serde_json::Deserializer::from_slice(&writer.output)
                .into_iter::<QueryEnvelope>()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(envelopes.len(), lines);
            for (index, envelope) in envelopes.iter().enumerate() {
                let QueryEvent::Summary(row) = &envelope.event else {
                    panic!("expected a summary row");
                };
                assert_eq!(row.rank, (index + 1) as u64);
            }
        }
    }

    fn finalized_fixture() -> crate::summary::FinalizedSummary {
        let mut aggregation = SummaryAggregator::with_limits(1, 2, u64::MAX, 2).unwrap();
        for surface in ["b", "b", "a", "c"] {
            aggregation
                .add(
                    crate::summary::SummaryPartition::pattern(0),
                    AggregationInput::Surface(surface.to_owned()),
                )
                .unwrap();
        }
        aggregation.finalize().unwrap()
    }

    fn complete_fixture() -> QueryComplete {
        QueryComplete {
            opportunities: None,
            policy_drops: None,
            definition_coverage: None,
            grouping_coverage: None,
            retained_matches: None,
            coverage: Coverage::Full,
            corpus: CompleteCorpus::Prepared {
                source_identity: "source".into(),
                analysis_identity: "analysis".into(),
            },
            counters: RunCounters::default(),
            elapsed_millis: 0,
            resources: ResourceHighWater::default(),
            committed_prefix: None,
            inventory: None,
            termination: Termination::Eof,
            scope: None,
        }
    }
}
