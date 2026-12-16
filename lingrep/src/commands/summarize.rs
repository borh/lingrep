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
    BlockSentenceRecords, CancellationFlag, ExecutionError, MatchSink, PolicySelection,
    SentenceLocation, SinkControl, cached_run_attributes, surface_group,
};
use lingrep_core::fsm::{
    CatalogPolicy, CompileOutput, DefinitionHits, Match, PublishedRecord, RecordView,
};
use lingrep_core::spill::{BudgetedWriter, TempBudget, TempReservation};
use lingrep_core::token_match::TokenSequence;
use rayon::prelude::*;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};

use super::CommandOutcome;
use super::query_resolution::{
    BlockSink, MatchingQuerySession, MatchingQuerySpec, MatchingRunOutcome, QueryProjection,
    QuerySampling, SentenceVisits, SourceProfile,
};
use super::query_scope::{document_values, parse_scope};
use super::query_support::{
    Finished, QueryRunFields, attribute_key, execution_output_error, execution_output_io,
    match_progress, projection_keys, publication, publish_run_and_definitions, query_run,
    with_run_id, write_vectors_notice, write_warning,
};
use crate::catalog_input::{AuthoredDefinition, load_and_compile_with_vectors};
use crate::cli::{ExecutionCliConfig, SummarizeArgs};
use crate::error::{CliError, FailureCode};
use crate::output::{SummaryTsvRow, sanitize_terminal, write_summary_tsv};
use crate::presentation::{OutputMode, ResultDelivery, resolve_summary_top};
use crate::protocol::diagnostic::DiagnosticStage;
use crate::protocol::query::summary::{take_summary_data, write_summary_json};
use crate::protocol::query::{
    Coverage, DocumentData, InventoryStats, QueryComplete, QueryEnvelope, QueryEvent, QueryMode,
    Termination,
};
use crate::protocol::{write_jsonl, write_jsonl_buffered};
use crate::summary::TableAggregation;
use crate::summary::{
    AggregationGroup, AggregationInput, AggregationKey, GroupingTally, MetadataValueTally,
    OwnedAggregationInput, RankedRows, SectionLabels, SectionMembership, SectionTally, SpillLayout,
    SummaryAggregator, SummaryPartition, SummaryRow, SummaryRows, VisitError, resident_keys,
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

fn summary_batch_rows(workers: usize) -> usize {
    // Row storage overlaps both the resident tally and serialized chunks.
    // Give each worker four chunks while retaining the global batch cap.
    workers
        .saturating_mul(4 * SUMMARY_SERIALIZE_ROWS)
        .min(SUMMARY_PUBLISH_ROWS)
}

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
                                write_summary_json(&mut lines, pattern, row)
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
    mut finalized: RankedRows<impl SummaryRows>,
    pattern_names: &[&str],
    mut complete: QueryComplete,
    writer: &mut SummaryOutput<'_, impl Write>,
) -> Result<u64, CliError> {
    let batch_rows = summary_batch_rows(writer.pool.current_num_threads());
    let mut batch = Vec::with_capacity(batch_rows);
    let mut publish = |batch: &mut Vec<SummaryRow>| -> Result<(), ExecutionError> {
        let written = writer.write_summaries(pattern_names, batch);
        batch.clear();
        written
    };
    let emitted = match finalized.visit(|row| {
        batch.push(row);
        if batch.len() == batch_rows {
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
}

struct SummaryPlan<'a> {
    spills: Result<SpillPlan, CliError>,
    prepared: PreparedSummary<'a>,
}

enum PreparedSummary<'a> {
    Corpus,
    Windows(WindowPlan),
    ByDocument,
    BySection(SectionLabels),
    ByMetadata {
        key: &'a str,
        documents: Box<lingrep_corpus::MetadataIndex>,
    },
    WriteTable {
        path: &'a std::path::Path,
    },
}

impl<'a> SummaryPlan<'a> {
    fn prepare(
        mode: &SummarizeMode<'a>,
        args: &SummarizeArgs,
        compiled: &CompileOutput,
        pattern_ordinals: &BTreeMap<String, u64>,
        session: &MatchingQuerySession,
        config: &ExecutionCliConfig,
        cancellation: &CancellationFlag,
    ) -> Result<Self, CliError> {
        let windows = if matches!(mode, SummarizeMode::Corpus) {
            window_plan(args, compiled, pattern_ordinals, session.bound.projection())
        } else {
            None
        };
        let spills = SpillPlan::fit(
            mode,
            windows.as_ref(),
            args.grouping_coverage,
            config.workers,
        );
        let fan_in = spills
            .as_ref()
            .map_or(SpillLayout::MINIMUM.merge_fan_in, |plan| {
                plan.layout.merge_fan_in
            });
        let provenance = || {
            session
                .provenance
                .as_deref()
                .expect("a prepared query opens provenance for --by-section and --by-metadata")
        };
        let prepared = match mode {
            SummarizeMode::Corpus => {
                windows.map_or(PreparedSummary::Corpus, PreparedSummary::Windows)
            }
            SummarizeMode::ByDocument { .. } => PreparedSummary::ByDocument,
            SummarizeMode::BySection => PreparedSummary::BySection(section_labels(
                provenance(),
                config.max_temp_bytes,
                fan_in,
                cancellation,
            )?),
            SummarizeMode::ByMetadata { key } => PreparedSummary::ByMetadata {
                key,
                documents: Box::new(document_values(
                    provenance(),
                    key,
                    fan_in,
                    Arc::new(TempBudget::new(config.max_temp_bytes)),
                    cancellation,
                )?),
            },
            SummarizeMode::WriteTable { path } => PreparedSummary::WriteTable { path },
        };
        Ok(Self { spills, prepared })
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
    Rows(SummaryAggregator, RowTally),
    WriteTable {
        aggregation: TableAggregation<'a>,
        documents: DocumentTallies,
    },
}

enum RowTally {
    None,
    Documents(DocumentTallies),
    Sections(SectionTally),
    Metadata(Box<MetadataValueTally>),
}

impl SummaryAccumulator<'_> {
    fn grouping_coverage(
        &self,
        selected: &BTreeSet<u64>,
        merge_fan_in: usize,
    ) -> io::Result<GroupingTally> {
        let (budget, by_document) = match self {
            Self::Rows(aggregation, tally) => (
                aggregation.temp_budget(),
                matches!(tally, RowTally::Documents(_)),
            ),
            Self::WriteTable { aggregation, .. } => (aggregation.temp_budget(), false),
            Self::Windows(_) => {
                return Err(io::Error::other(
                    "grouping coverage disables the window fast path",
                ));
            }
        };
        GroupingTally::new(selected.iter().copied(), by_document, merge_fan_in, budget)
    }

    fn needs_sentence_locations(&self) -> bool {
        !matches!(self, Self::Rows(_, RowTally::None) | Self::Windows(_))
    }

    fn observes_slots(&self) -> bool {
        matches!(
            self,
            Self::Rows(_, RowTally::Sections(_) | RowTally::Metadata(_))
        )
    }

    fn partition(&self, pattern_ordinal: u64, location: &SentenceLocation) -> SummaryPartition {
        match self {
            Self::Rows(_, RowTally::Documents(_)) => {
                SummaryPartition::document(pattern_ordinal, location.document_ordinal)
            }
            Self::WriteTable { .. } => SummaryPartition::sentence(
                pattern_ordinal,
                location.document_id.get(),
                location.corpus_sentence_ordinal,
            ),
            Self::Windows(_) | Self::Rows(..) => SummaryPartition::pattern(pattern_ordinal),
        }
    }

    fn observe_document(
        &mut self,
        location: &SentenceLocation,
        tokens: usize,
    ) -> Result<(), ExecutionError> {
        match self {
            Self::Rows(_, RowTally::Documents(documents)) | Self::WriteTable { documents, .. } => {
                documents.observe(location, tokens)
            }
            _ => Ok(()),
        }
    }

    fn observe_slots(
        &mut self,
        location: &SentenceLocation,
        tokens: usize,
        groups: &[CountedObservation],
    ) -> Result<(), ExecutionError> {
        self.observe_slot_patterns(
            location,
            tokens,
            groups.iter().map(|group| {
                (
                    group.observation.partition().pattern_ordinal,
                    group.occurrences,
                )
            }),
        )
    }

    fn observe_slot_patterns(
        &mut self,
        location: &SentenceLocation,
        tokens: usize,
        patterns: impl Iterator<Item = (u64, usize)>,
    ) -> Result<(), ExecutionError> {
        let observed = match self {
            Self::Rows(_, RowTally::Sections(sections)) => {
                sections.observe_counts(location.corpus_sentence_ordinal, tokens, patterns)
            }
            Self::Rows(_, RowTally::Metadata(values)) => {
                values.observe_counts(location.corpus_sentence_ordinal, tokens, patterns)
            }
            _ => return Ok(()),
        };
        observed.map_err(ExecutionError::SinkIo)
    }

    fn add_counted(
        &mut self,
        key: AggregationKey,
        occurrences: usize,
    ) -> Result<(), ExecutionError> {
        let aggregation = match self {
            Self::Windows(_) => {
                return Err(ExecutionError::Sink(
                    "summary counts token windows, not matches".into(),
                ));
            }
            Self::Rows(aggregation, _) => aggregation,
            Self::WriteTable { aggregation, .. } => aggregation.counts_mut(),
        };
        aggregation
            .add_counted(key, occurrences)
            .map_err(ExecutionError::SinkIo)
    }
}

enum RowExtras<'b> {
    None,
    Documents(FinalizedDocumentTallies),
    Sections(Box<crate::summary::SectionRecords<'b>>),
    MetadataValues(Box<crate::summary::MetadataValueRecords<'b>>),
}

enum FinalizedSummarizeOutput<'a, 'b> {
    Windows(RankedRows<crate::window_summary::FinalizedWindows>),
    Rows {
        finalized: RankedRows<crate::summary::FinalizedSummary>,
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
            Self::Windows(windows) => windows.source().peak_temp_bytes(),
            Self::Rows { finalized, .. } => finalized.source().peak_temp_bytes(),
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
    compiled: &CompileOutput,
    pattern_ordinals: &BTreeMap<String, u64>,
    projection: &lingrep_core::token_match::BoundProjection,
) -> Option<WindowPlan> {
    if args.by_span.is_some()
        || args.by_token_width
        || args.grouping_coverage
        || args.trace_policy.is_some()
    {
        return None;
    }
    WindowPlan::new(
        &compiled.matcher.token_windows()?,
        pattern_ordinals,
        projection,
    )
}

impl<'a> PreparedSummary<'a> {
    fn into_accumulator(
        self,
        layout: SpillLayout,
        max_temp_bytes: u64,
    ) -> Result<SummaryAccumulator<'a>, CliError> {
        let fresh_budget = || Arc::new(TempBudget::new(max_temp_bytes));
        let rows = |budget, tally| {
            SummaryAccumulator::Rows(
                SummaryAggregator::with_shared_budget(
                    resident_keys(),
                    layout.merge_fan_in,
                    layout.shards,
                    budget,
                ),
                tally,
            )
        };
        Ok(match self {
            Self::Windows(plan) => {
                SummaryAccumulator::Windows(plan.tally(fresh_budget(), layout.merge_fan_in))
            }
            Self::Corpus => rows(fresh_budget(), RowTally::None),
            Self::ByDocument => {
                let budget = fresh_budget();
                let documents = DocumentTallies::new(Arc::clone(&budget));
                rows(budget, RowTally::Documents(documents))
            }
            Self::BySection(labels) => rows(
                Arc::clone(&labels.budget),
                RowTally::Sections(
                    SectionTally::from_labels(labels, resident_keys(), layout.merge_fan_in)
                        .map_err(CliError::Aggregation)?,
                ),
            ),
            Self::ByMetadata { key, documents } => rows(
                documents.temp_budget(),
                RowTally::Metadata(Box::new(
                    MetadataValueTally::from_index(key.to_owned(), *documents, layout.merge_fan_in)
                        .map_err(CliError::Aggregation)?,
                )),
            ),
            Self::WriteTable { path } => {
                let aggregation = TableAggregation::new(max_temp_bytes, layout, path);
                SummaryAccumulator::WriteTable {
                    documents: DocumentTallies::for_table(aggregation.temp_budget(), path),
                    aggregation,
                }
            }
        })
    }
}

/// The inputs a `--write-table` finalization adds to the accumulated counts.
struct TableContext<'a> {
    catalog_fingerprint: String,
    pattern_ordinals: &'a BTreeMap<String, u64>,
    pool: Arc<rayon::ThreadPool>,
    terminal: &'a TerminalArbiter,
}

impl<'a> SummaryAccumulator<'a> {
    fn finalize<'b>(
        self,
        complete_corpus: &crate::protocol::query::CompleteCorpus,
        published: &[u64],
        pattern_names: &'b [&'b str],
        top: Option<u64>,
        table: TableContext<'_>,
    ) -> Result<Option<FinalizedSummarizeOutput<'a, 'b>>, CliError> {
        let finalized = match self {
            Self::Windows(windows) => FinalizedSummarizeOutput::Windows(
                windows
                    .finalize(&table.pool, top)
                    .map_err(CliError::Aggregation)?,
            ),
            Self::Rows(aggregation, tally) => {
                let finalized = aggregation
                    .finalize_top(top)
                    .map_err(CliError::Aggregation)?;
                let extras = match tally {
                    RowTally::None => RowExtras::None,
                    RowTally::Documents(documents) => {
                        RowExtras::Documents(documents.finish().map_err(CliError::Aggregation)?)
                    }
                    RowTally::Sections(sections) => RowExtras::Sections(Box::new(
                        sections
                            .into_records(published, pattern_names)
                            .map_err(CliError::Aggregation)?,
                    )),
                    RowTally::Metadata(values) => {
                        let records = match values.into_records(published, pattern_names) {
                            Ok(records) => records,
                            Err(_) if table.terminal.cancellation().is_cancelled() => {
                                return Ok(None);
                            }
                            Err(error) => return Err(CliError::Aggregation(error)),
                        };
                        RowExtras::MetadataValues(Box::new(records))
                    }
                };
                FinalizedSummarizeOutput::Rows { finalized, extras }
            }
            Self::WriteTable {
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
                let path = aggregation.destination();
                match write_count_table(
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
    event_writer: &mut SummaryOutput<'_, W>,
) -> Result<(), CliError> {
    let pattern_names = extras_context.pattern_names;
    match finalized_output {
        FinalizedSummarizeOutput::Windows(windows) => {
            publish_summary_rows_and_complete(windows, pattern_names, complete, event_writer)?;
        }
        FinalizedSummarizeOutput::Rows { finalized, extras } => {
            publish_row_extras(
                extras,
                extras_context,
                event_writer.writer,
                event_writer.scratch,
            )?;
            publish_summary_rows_and_complete(finalized, pattern_names, complete, event_writer)?;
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

impl<'a> SummaryPlan<'a> {
    fn open(
        self,
        coverage_patterns: Option<&BTreeSet<u64>>,
        config: &ExecutionCliConfig,
        run_id: &str,
    ) -> Result<(SummaryAccumulator<'a>, Option<GroupingTally>), CliError> {
        let SpillPlan { layout, warning } = self.spills?;
        if let Some(message) = warning {
            write_warning(
                &config.stderr,
                config.diagnostic_format,
                DiagnosticStage::Aggregation,
                "open_file_limit",
                message,
                Some(run_id),
                Vec::new(),
            )
            .map_err(CliError::Io)?;
        }
        let accumulator = self
            .prepared
            .into_accumulator(layout, config.max_temp_bytes)?;
        let grouping_coverage = coverage_patterns
            .map(|selected| accumulator.grouping_coverage(selected, layout.merge_fan_in))
            .transpose()
            .map_err(CliError::Aggregation)?;
        Ok((accumulator, grouping_coverage))
    }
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
    let plan = match SummaryPlan::prepare(
        &mode,
        args,
        &compiled,
        &pattern_ordinals,
        &session,
        config,
        terminal.cancellation(),
    ) {
        Ok(plan) => plan,
        Err(_) if terminal.cancellation().is_cancelled() => return Ok(CommandOutcome::Cancelled),
        Err(error) => return Err(error),
    };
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

        let (accumulator, grouping_coverage) = match plan.open(
            args.grouping_coverage
                .then_some(&pattern_projection.selected),
            config,
            &run_id,
        ) {
            Ok(opened) => opened,
            Err(_) if terminal.cancellation().is_cancelled() => {
                return Ok(CommandOutcome::Cancelled);
            }
            Err(error) => return Err(error),
        };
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
        let outcome = match session.execute_with_blocks(
            publication(PolicySelection::Apply, args.trace_policy)
                .with_policy_drops(args.policy_drops),
            config,
            terminal,
            &mut sink,
            &mut match_progress(presentation_progress.clone()),
        ) {
            Ok(outcome) => outcome,
            Err(ExecutionError::SinkIo(error))
                if error.kind() == io::ErrorKind::Interrupted
                    && terminal.cancellation().is_cancelled() =>
            {
                return Ok(CommandOutcome::Cancelled);
            }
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
        let finished = completed.finish(
            Coverage::Full,
            || terminal.try_claim_completion(),
            |complete_corpus| {
                let mut grouping_coverage = grouping_coverage
                    .map(GroupingTally::into_records)
                    .transpose()
                    .map_err(CliError::Aggregation)?;
                let complete_grouping_coverage = grouping_coverage
                    .as_mut()
                    .map(|coverage| coverage.take_partition(None, &pattern_names))
                    .transpose()
                    .map_err(CliError::Aggregation)?;
                let finalized = accumulator.finalize(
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
        )?;
        let Finished::Publish((
            query,
            (finalized_output, grouping_coverage, complete_grouping_coverage),
        )) = finished
        else {
            return Ok(CommandOutcome::Cancelled);
        };
        let records_unkeyed = match &finalized_output {
            FinalizedSummarizeOutput::Windows(windows) => windows.source().records_unkeyed(),
            FinalizedSummarizeOutput::Rows { .. } | FinalizedSummarizeOutput::Table { .. } => {
                records_unkeyed
            }
        };
        if let Some(inventory) = query
            .inventory
            .as_ref()
            .filter(|stats| stats.alias_documents != 0)
        {
            write_alias_warning(config, &run_id, inventory)?;
        }

        // `summarize` publishes no per-match prefix, so it always runs to
        // completion: its basis is the corpus on both paths.
        let scope_report = query
            .metrics
            .scope_report(scope_clause.as_ref(), false, config)?;
        let complete = QueryComplete {
            opportunities: None,
            policy_drops: query
                .metrics
                .report
                .program_stats
                .policy_drops(catalog_policy),
            definition_coverage,
            grouping_coverage: complete_grouping_coverage,
            retained_matches: None,
            coverage: Coverage::Full,
            corpus: query.corpus,
            counters: query.metrics.run_counters(0, records_unkeyed, 0)?,
            elapsed_millis: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
            resources: query
                .metrics
                .resource_high_water(finalized_output.peak_temp_bytes(), config),
            committed_prefix: None,
            inventory: query.inventory,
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
    rows: crate::summary::FinalizedSummary,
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
        rows.ranked(top),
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
    max_temp_bytes: u64,
    merge_fan_in: usize,
    cancellation: &CancellationFlag,
) -> Result<SectionLabels, CliError> {
    let budget = Arc::new(TempBudget::new(max_temp_bytes));
    let (names, spans) = provenance
        .block_on(lingrep_corpus::SectionSpans::read_with_fan_in(
            provenance.view(),
            resident_keys(),
            merge_fan_in,
            Arc::clone(&budget),
            cancellation,
        ))
        .map_err(|error| match error {
            lingrep_corpus::CorpusError::Io(error) => CliError::Aggregation(error),
            other => CliError::from(other),
        })?;
    if names.is_empty() {
        return Err(CliError::InvalidArgs(
            "--by-section requires section labels, but this artifact records none".to_owned(),
        ));
    }
    Ok(SectionLabels {
        names,
        membership: SectionMembership::Spans(Box::new(spans)),
        budget,
    })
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
    table_directory: Option<std::path::PathBuf>,
    current: Option<(u64, DocumentTally)>,
    buffer: Vec<u8>,
    spool: Option<BufWriter<BudgetedWriter<File>>>,
    budget: Arc<TempBudget>,
    records: u64,
}

impl DocumentTallies {
    fn for_table(budget: Arc<TempBudget>, destination: &std::path::Path) -> Self {
        let mut counts = Self::new(budget);
        counts.table_directory = Some(
            destination
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."))
                .to_owned(),
        );
        counts
    }

    fn new(budget: Arc<TempBudget>) -> Self {
        Self {
            current: None,
            table_directory: None,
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
        if self.table_directory.is_some() {
            tally.source_name = Arc::from("");
            tally.source_metadata = None;
        }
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
                match &self.table_directory {
                    Some(dir) => tempfile::tempfile_in(dir)?,
                    None => tempfile::tempfile()?,
                },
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

impl SummarizeMode<'_> {
    fn fit_layout(
        &self,
        windows: Option<&WindowPlan>,
        requested: SpillLayout,
        grouping_coverage: bool,
        available: usize,
    ) -> Result<SpillLayout, usize> {
        let minimum = SpillLayout::MINIMUM;
        let (extra_files, extra_tallies) = match self {
            Self::Corpus if windows.is_some() => {
                // A window merge opens one output alongside its input runs.
                let reserved = RESERVED_FILES + 1;
                let fan_in = requested
                    .merge_fan_in
                    .min(available.saturating_sub(reserved));
                return (fan_in >= minimum.merge_fan_in)
                    .then_some(SpillLayout {
                        merge_fan_in: fan_in,
                        ..requested
                    })
                    .ok_or(reserved + minimum.merge_fan_in);
            }
            Self::Corpus => (0, 0),
            Self::ByDocument { .. } => (1, 0),
            // A spilled membership stream keeps one reader open while totals merge.
            Self::BySection | Self::ByMetadata { .. } => (1, 1),
            Self::WriteTable { .. } => (COUNT_TABLE_WRITER_FILES, 0),
        };
        let reserved = RESERVED_FILES + extra_files;
        let tallies = extra_tallies + usize::from(grouping_coverage);
        requested
            .fit(tallies, available.saturating_sub(reserved))
            .ok_or(reserved + minimum.files_open_at_once(tallies))
    }
}

struct SpillPlan {
    layout: SpillLayout,
    warning: Option<String>,
}

impl SpillPlan {
    fn fit(
        mode: &SummarizeMode<'_>,
        windows: Option<&WindowPlan>,
        grouping_coverage: bool,
        workers: usize,
    ) -> Result<Self, CliError> {
        let requested = SpillLayout::new(workers.clamp(1, 8));
        let Some(files) = crate::open_files::OpenFiles::current() else {
            return Ok(Self {
                layout: requested,
                warning: None,
            });
        };
        let layout = mode
            .fit_layout(windows, requested, grouping_coverage, files.available())
            .map_err(|minimum_files| CliError::CommandFailure {
                code: FailureCode::Io,
                message: format!(
                    "summarize needs at least {} more open files, but the open-file limit is {} \
                     and {} are open; raise the open-file limit",
                    minimum_files, files.limit, files.open,
                ),
            })?;
        let warning = (layout != requested).then(|| {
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
            format!(
                "the open-file limit is {} and {} files are open, so summarize {}, which may be \
                 slower; raise the open-file limit to restore the defaults",
                files.limit,
                files.open,
                changes.join(" and "),
            )
        });
        Ok(Self { layout, warning })
    }
}

fn write_count_table(
    key: lingrep_corpus::CountTableKey,
    aggregation: TableAggregation<'_>,
    documents: DocumentTallies,
    pattern_ordinals: &BTreeMap<String, u64>,
    pattern_names: &[&str],
    pool: Arc<rayon::ThreadPool>,
    cancellation: &lingrep_core::execution::CancellationFlag,
) -> Result<(lingrep_corpus::StagedCountTable, u64), CliError> {
    let path = aggregation.destination();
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
    let mut documents = documents.finish().map_err(CliError::Aggregation)?;
    let totals = std::iter::from_fn(move || {
        if cancellation.is_cancelled() {
            return Some(Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "table documents cancelled",
            )));
        }
        documents.next().transpose().map(|row| {
            row.map(|(_, tally)| lingrep_corpus::DocumentTotals {
                document_id: tally.document_id,
                sentences: tally.sentences,
                tokens: tally.tokens,
            })
        })
    });
    let budget = aggregation.temp_budget();
    let (mut finalized, vocabulary) = aggregation
        .finalize(cancellation)
        .map_err(CliError::Aggregation)?;
    let mut writer = lingrep_corpus::CountTableWriter::from_vocabulary(
        vocabulary,
        key,
        names,
        finalized.schemas(),
        totals,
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
            } => writer
                .document_index(document_ordinal)
                .and_then(|document| writer.add_sentence(document, sentence_ordinal, count)),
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

// Raw matches borrow the caller's batch. Published records surrender their projected fields.
trait SummaryRecord {
    fn view(&self) -> RecordView<'_>;

    fn into_group(
        self,
        policy: &CatalogPolicy,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
    ) -> Result<Option<OwnedAggregationInput>, ExecutionError>;
}

impl SummaryRecord for &Match {
    fn view(&self) -> RecordView<'_> {
        RecordView::raw(self)
    }

    fn into_group(
        self,
        policy: &CatalogPolicy,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
    ) -> Result<Option<OwnedAggregationInput>, ExecutionError> {
        Ok(
            AggregationInput::from_record(policy, location, sentence, &self.view())?
                .map(AggregationInput::into_owned),
        )
    }
}

impl SummaryRecord for PublishedRecord {
    fn view(&self) -> RecordView<'_> {
        RecordView::published(self)
    }

    fn into_group(
        self,
        policy: &CatalogPolicy,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
    ) -> Result<Option<OwnedAggregationInput>, ExecutionError> {
        OwnedAggregationInput::from_published(policy, location, sentence, self)
    }
}

impl SummarySink<'_> {
    fn partition(
        &self,
        pattern_ordinal: u64,
        location: &SentenceLocation,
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
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
    ) -> Result<(), ExecutionError> {
        self.span_grouping.observe(sentence);
        self.accumulator.observe_document(location, sentence.len())
    }

    fn span_surface(
        kind: &str,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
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

    fn selected_ordinal(&self, pattern: &str) -> Result<Option<u64>, ExecutionError> {
        let ordinal = self
            .pattern_ordinals
            .get(pattern)
            .copied()
            .ok_or_else(|| ExecutionError::Sink("unknown summary pattern".into()))?;
        Ok(Some(ordinal).filter(|ordinal| {
            self.selected_patterns
                .is_none_or(|selected| selected.contains(ordinal))
        }))
    }

    fn project(
        &self,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        record: impl SummaryRecord,
    ) -> Result<Option<Observation>, ExecutionError> {
        let view = record.view();
        let Some(ordinal) = self.selected_ordinal(view.pattern)? else {
            return Ok(None);
        };
        let partition = self.partition(ordinal, location, view.start, view.end)?;
        let group = if let Some(kind) = self.span_grouping.kind() {
            Self::span_surface(kind, location, sentence, view.start, view.end)?
                .map(OwnedAggregationInput::Surface)
        } else {
            record.into_group(self.policy, location, sentence)?
        };
        Ok(Some(Observation::new(partition, group)))
    }

    fn project_sentence(
        &self,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        records: impl Iterator<Item = impl SummaryRecord>,
    ) -> Result<Vec<CountedObservation>, ExecutionError> {
        combine_observations(
            records.filter_map(|record| self.project(location, sentence, record).transpose()),
        )
    }

    fn commit_observation(
        &mut self,
        observation: Observation,
        occurrences: usize,
    ) -> Result<(), ExecutionError> {
        if let Some(coverage) = self.grouping_coverage.as_mut() {
            coverage
                .observe(
                    observation.partition().without_token_width(),
                    matches!(observation, Observation::Keyed(_)),
                    occurrences,
                )
                .map_err(ExecutionError::SinkIo)?;
        }
        match observation {
            Observation::Keyed(key) => self.accumulator.add_counted(key, occurrences)?,
            Observation::Unkeyed(_) => self.records_unkeyed += occurrences as u64,
        }
        Ok(())
    }

    fn commit_groups(
        &mut self,
        groups: impl IntoIterator<Item = CountedObservation>,
    ) -> Result<usize, ExecutionError> {
        let mut records_emitted = 0;
        for CountedObservation {
            observation,
            occurrences,
        } in groups
        {
            self.commit_observation(observation, occurrences)?;
            records_emitted += occurrences;
        }
        Ok(records_emitted)
    }

    fn commit_sentence(
        &mut self,
        location: &SentenceLocation,
        tokens: usize,
        groups: Vec<CountedObservation>,
    ) -> Result<SinkControl, ExecutionError> {
        self.accumulator.observe_slots(location, tokens, &groups)?;
        let records_emitted = self.commit_groups(groups)?;
        Ok(SinkControl::Continue { records_emitted })
    }
}

impl MatchSink for SummarySink<'_> {
    type Error = ExecutionError;

    fn wants_parallel_records_partition(&self) -> bool {
        true
    }

    fn counts_token_windows(&self) -> bool {
        matches!(self.accumulator, SummaryAccumulator::Windows(_))
    }

    fn push_windows<V: TokenSequence + Sync>(
        &mut self,
        pool: &rayon::ThreadPool,
        _locations: &[SentenceLocation],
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
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        self.observe_sentence(location, sentence)?;
        let mut records_emitted = 0;
        let mut matched = Vec::new();
        for record in matches {
            if let Some(hits) = &mut self.definition_hits {
                hits.record(&record.pattern);
            }
            let Some(observation) = self.project(location, sentence, record)? else {
                continue;
            };
            if self.accumulator.observes_slots() {
                matched.push((observation.partition().pattern_ordinal, 1));
            }
            self.commit_observation(observation, 1)?;
            records_emitted += 1;
        }
        self.accumulator
            .observe_slot_patterns(location, sentence.len(), matched.into_iter())?;
        Ok(SinkControl::Continue { records_emitted })
    }

    fn push_records(
        &mut self,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        records: Vec<PublishedRecord>,
    ) -> Result<SinkControl, ExecutionError> {
        self.observe_sentence(location, sentence)?;
        if let Some(hits) = &mut self.definition_hits {
            for record in &records {
                hits.record(&record.raw.pattern);
            }
        }
        let groups = self.project_sentence(location, sentence, records.into_iter())?;
        self.commit_sentence(location, sentence.len(), groups)
    }

    fn push_records_partition<V: TokenSequence + Sync>(
        &mut self,
        pool: &rayon::ThreadPool,
        locations: &[SentenceLocation],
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
                            self.project_sentence(location, sentence, records.into_iter())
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
            controls.push(self.commit_sentence(location, sentence.len(), groups?)?);
            if cancel.is_cancelled() {
                return Ok((controls, true));
            }
        }
        Ok((controls, false))
    }
}

struct PreparedSummaryBlock {
    definition_hits: Option<DefinitionHits>,
    observed_span_grouping: bool,
    groups: Vec<CountedObservation>,
    sentence_records: Vec<(SentenceLocation, usize, usize)>,
}

impl BlockSink for SummarySink<'_> {
    type Block = PreparedSummaryBlock;

    fn begin_block(&self, sentences: usize) -> Self::Block {
        PreparedSummaryBlock {
            definition_hits: self
                .definition_hits
                .as_ref()
                .map(|_| DefinitionHits::default()),
            observed_span_grouping: false,
            groups: Vec::new(),
            sentence_records: if self.accumulator.needs_sentence_locations() {
                Vec::with_capacity(sentences)
            } else {
                Vec::new()
            },
        }
    }

    fn collect_sentence(
        &self,
        block: &mut Self::Block,
        location: &SentenceLocation,
        sentence: &lingrep_core::token_match::BoundTokenSentence,
        records: BlockSentenceRecords,
    ) -> Result<(), ExecutionError> {
        if let Some(kind) = self.span_grouping.kind()
            && !block.observed_span_grouping
        {
            block.observed_span_grouping = sentence.spans().iter().any(|span| span.kind == kind);
        }
        let routed = match records {
            BlockSentenceRecords::Published(records) => {
                if let Some(hits) = &mut block.definition_hits {
                    for record in &records {
                        hits.record(&record.raw.pattern);
                    }
                }
                self.project_sentence(location, sentence, records.into_iter())?
            }
            BlockSentenceRecords::Raw(matches) => {
                if let Some(hits) = &mut block.definition_hits {
                    for record in &matches {
                        hits.record(&record.pattern);
                    }
                }
                self.project_sentence(location, sentence, matches.iter())?
            }
        };
        if self.accumulator.needs_sentence_locations() {
            block
                .sentence_records
                .push((location.clone(), sentence.len(), routed.len()));
        }
        block.groups.extend(routed);
        Ok(())
    }

    fn commit_block(
        &mut self,
        block: Self::Block,
        cancel: &CancellationFlag,
    ) -> Result<Option<usize>, ExecutionError> {
        if let (Some(total), Some(hits)) = (&mut self.definition_hits, block.definition_hits) {
            total.merge(hits);
        }
        if block.observed_span_grouping {
            self.span_grouping.mark_observed();
        }
        if !self.accumulator.observes_slots() {
            for (location, token_count, _) in &block.sentence_records {
                self.accumulator.observe_document(location, *token_count)?;
            }
            return self.commit_groups(block.groups).map(Some);
        }

        let mut emitted = 0;
        let mut groups = block.groups.into_iter();
        for (location, token_count, group_len) in block.sentence_records {
            if cancel.is_cancelled() {
                return Ok(None);
            }
            self.accumulator.observe_slots(
                &location,
                token_count,
                &groups.as_slice()[..group_len],
            )?;
            emitted += self.commit_groups(groups.by_ref().take(group_len))?;
        }
        debug_assert!(groups.as_slice().is_empty());
        Ok(Some(emitted))
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
enum Observation {
    Keyed(AggregationKey),
    Unkeyed(SummaryPartition),
}

impl Observation {
    fn new(partition: SummaryPartition, group: Option<OwnedAggregationInput>) -> Self {
        match group {
            Some(group) => Self::Keyed(AggregationKey::new(partition, group)),
            None => Self::Unkeyed(partition),
        }
    }

    fn partition(&self) -> SummaryPartition {
        match self {
            Self::Keyed(key) => key.partition(),
            Self::Unkeyed(partition) => *partition,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CountedObservation {
    observation: Observation,
    occurrences: usize,
}

// First-occurrence order determines when the aggregator reaches its resident key limit.
fn combine_observations(
    records: impl Iterator<Item = Result<Observation, ExecutionError>>,
) -> Result<Vec<CountedObservation>, ExecutionError> {
    const LINEAR_SCAN_LIMIT: usize = 32;
    if let Some(capacity) = records.size_hint().1.filter(|&n| n <= LINEAR_SCAN_LIMIT) {
        let mut combined: Vec<CountedObservation> = Vec::with_capacity(capacity);
        for observation in records {
            let observation = observation?;
            if let Some(entry) = combined
                .iter_mut()
                .find(|entry| entry.observation == observation)
            {
                entry.occurrences += 1;
            } else {
                combined.push(CountedObservation {
                    observation,
                    occurrences: 1,
                });
            }
        }
        return Ok(combined);
    }
    let mut counts = indexmap::IndexMap::<Observation, usize, rustc_hash::FxBuildHasher>::default();
    for observation in records {
        *counts.entry(observation?).or_default() += 1;
    }
    Ok(counts
        .into_iter()
        .map(|(observation, occurrences)| CountedObservation {
            observation,
            occurrences,
        })
        .collect())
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

    #[test]
    fn each_summary_plan_fits_at_its_minimum_open_file_budget() {
        use lingrep_core::fsm::{TokenWindow, WindowKeyField};
        let window = TokenWindow {
            name: "word".into(),
            width: 1,
            key: vec![WindowKeyField {
                name: "upos".into(),
                position: 0,
                attribute: lingrep_core::token_match::AttributeKey::new("upos").unwrap(),
            }],
        };
        let projection = lingrep_core::corpus::conllu::token_schema()
            .bind_projection([window.key[0].attribute.clone()])
            .unwrap();
        let windows = WindowPlan::new(
            &[window],
            &BTreeMap::from([("word".into(), 0)]),
            &projection,
        )
        .unwrap();
        let requested = SpillLayout {
            shards: 1,
            merge_fan_in: 8,
        };
        for (mode, windows, coverage, minimum) in [
            (SummarizeMode::Corpus, Some(&windows), false, 7),
            (SummarizeMode::Corpus, None, false, 8),
            (
                SummarizeMode::ByDocument {
                    metadata_projection: None,
                },
                None,
                true,
                12,
            ),
            (SummarizeMode::BySection, None, false, 12),
            (
                SummarizeMode::ByMetadata {
                    key: "@document.author",
                },
                None,
                true,
                15,
            ),
            (
                SummarizeMode::WriteTable {
                    path: std::path::Path::new("counts"),
                },
                None,
                false,
                24,
            ),
        ] {
            assert_eq!(
                mode.fit_layout(windows, requested, coverage, minimum),
                Ok(SpillLayout::MINIMUM)
            );
            assert_eq!(
                mode.fit_layout(windows, requested, coverage, minimum - 1),
                Err(minimum)
            );
        }
    }

    #[test]
    fn sentence_records_combine_by_partition_and_group_in_first_occurrence_order() {
        let first = SummaryPartition::pattern(0);
        let second = SummaryPartition::pattern(1);
        let unit = |partition, value: &str| {
            Observation::new(
                partition,
                Some(OwnedAggregationInput::Unit(value.to_owned())),
            )
        };
        let counted = |observation, occurrences| CountedObservation {
            observation,
            occurrences,
        };
        for repeats in [1, 7] {
            let records = (0..repeats)
                .flat_map(|_| {
                    [
                        unit(first, "b"),
                        unit(first, "a"),
                        Observation::Unkeyed(first),
                        unit(first, "b"),
                        unit(second, "b"),
                        Observation::Unkeyed(first),
                        Observation::Unkeyed(second),
                        unit(first, "b"),
                    ]
                })
                .map(Ok);
            assert_eq!(
                combine_observations(records).unwrap(),
                vec![
                    counted(unit(first, "b"), 3 * repeats),
                    counted(unit(first, "a"), repeats),
                    counted(Observation::Unkeyed(first), 2 * repeats),
                    counted(unit(second, "b"), repeats),
                    counted(Observation::Unkeyed(second), repeats),
                ]
            );
        }
    }

    #[test]
    fn summary_batches_scale_with_workers_and_stay_capped() {
        let single = summary_batch_rows(1);
        assert!((SUMMARY_SERIALIZE_ROWS..=1024).contains(&single));
        assert_eq!(summary_batch_rows(2), 2 * single);
        assert_eq!(summary_batch_rows(usize::MAX), SUMMARY_PUBLISH_ROWS);
    }

    #[test]
    fn scalar_key_summary_batches_match_the_query_protocol_byte_for_byte() {
        use crate::summary::SummaryScope;
        use lingrep_core::fsm::ProjectedKeyField;

        let patterns = ["例\"\n", "b"];
        let scopes = [
            SummaryScope::Corpus,
            SummaryScope::Document(u64::MAX),
            SummaryScope::CorpusTokenWidth(2),
            SummaryScope::DocumentTokenWidth {
                document_ordinal: 0,
                token_width: 3,
            },
        ];
        let mut rows = (0..=SUMMARY_SERIALIZE_ROWS)
            .map(|i| SummaryRow {
                partition: SummaryPartition {
                    pattern_ordinal: (i % patterns.len()) as u64,
                    scope: scopes[i % scopes.len()],
                },
                group: AggregationGroup::Key(
                    ["", "\0\t\\\"\n", "語😀"]
                        .into_iter()
                        .take(i % 4)
                        .map(|value| ProjectedKeyField {
                            name: "a\"\\\t".into(),
                            value: value.into(),
                        })
                        .collect(),
                ),
                count: u64::MAX,
                rank: i as u64 + 1,
            })
            .collect::<Vec<_>>();
        let mut expected = Vec::new();
        for mut row in rows.clone() {
            let pattern = summary_pattern(&patterns, &row).unwrap();
            let event = QueryEvent::Summary(take_summary_data(pattern, &mut row));
            serde_json::to_writer(&mut expected, &QueryEnvelope::new(event)).unwrap();
            expected.push(b'\n');
        }
        let mut actual = Vec::new();
        SummaryOutput {
            writer: &mut actual,
            scratch: &mut Vec::new(),
            output: OutputMode::Jsonl,
            pool: &rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        }
        .write_summaries(&patterns, &mut rows)
        .unwrap();
        assert_eq!(actual, expected);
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
                finalized_fixture().ranked(None),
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
