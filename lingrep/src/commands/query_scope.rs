//! Shared scope parsing, prepared resolution, and completion reporting.

use std::collections::BTreeSet;

use lingrep_core::corpus::ScopeCounts;
use lingrep_core::scope::ScopeClause;
use lingrep_corpus::BlockingProvenance;

use crate::error::CliError;
use crate::protocol::query::{ScopeBasis, ScopeReport};
use crate::section_diagnostics::refuse_unanswerable;
use lingrep_corpus::{PreparedScopeError, ScopeResolution};

pub(super) fn warn_unavailable_metadata(
    scope: &ScopeResolution,
    config: &crate::cli::ExecutionCliConfig,
    run_id: Option<&str>,
) -> Result<(), CliError> {
    if scope.unavailable_metadata_keys.is_empty() {
        return Ok(());
    }
    let keys = scope.unavailable_metadata_keys.join(", ");
    super::query_support::write_warning(
        &config.stderr,
        config.diagnostic_format,
        crate::protocol::diagnostic::DiagnosticStage::Input,
        "scope_field_unavailable",
        format!("corpus does not supply scope fields {keys}. Run `ling corpus inspect --metadata CORPUS` to see available fields."),
        run_id,
        vec!["Run ling corpus inspect --metadata CORPUS".into()],
    ).map_err(CliError::Io)
}

/// Parses a `--where` clause, reporting the offending byte.
pub(crate) fn parse_scope(clause: Option<&str>) -> Result<Option<ScopeClause>, CliError> {
    parse_scope_flag("--where", clause)
}

/// [`parse_scope`] for a clause given to `flag`, which the error names.
pub(crate) fn parse_scope_flag(
    flag: &str,
    clause: Option<&str>,
) -> Result<Option<ScopeClause>, CliError> {
    clause
        .map(|source| {
            ScopeClause::parse(source).map_err(|error| {
                CliError::InvalidArgs(format!(
                    "{flag} is not a valid scope clause at byte {}: {error}",
                    error.byte_range.start
                ))
            })
        })
        .transpose()
}

/// Resolves a prepared-corpus clause and returns recorded section labels for diagnostics.
pub(crate) fn resolve_prepared_scope(
    reader: &BlockingProvenance,
    clause: &ScopeClause,
) -> Result<(ScopeResolution, BTreeSet<String>), CliError> {
    lingrep_corpus::resolve_prepared_scope(reader.view(), reader, clause).map_err(|error| {
        match error {
            PreparedScopeError::NoSectionLabels => {
                refuse_unanswerable(clause, false, "this artifact").expect_err("names sections")
            }
            PreparedScopeError::Corpus(error) => error.into(),
            PreparedScopeError::Resolution(error) => CliError::Corpus(match error.document_id {
                Some(id) => format!("document {}: {}", id.get(), error.message),
                None => error.message,
            }),
        }
    })
}

pub(crate) fn resolve_document(
    reader: &BlockingProvenance,
    document: u64,
    document_count: u64,
) -> Result<ScopeResolution, CliError> {
    use lingrep_core::execution::SentenceAdmission;
    use lingrep_core::scope::ScopeUniverse;

    let mut pages = reader.view().document_metadata_pages();
    while let Some(page) = reader.block_on(pages.next_page())? {
        if let Some(row) = page.iter().find(|row| row.document_id.get() == document) {
            return Ok(ScopeResolution {
                admission: SentenceAdmission::Documents(std::iter::once(document).collect()),
                documents: ScopeUniverse {
                    admitted: 1,
                    excluded_by_predicate: document_count - 1,
                    ..ScopeUniverse::default()
                },
                sentences: ScopeUniverse {
                    admitted: row.sentence_count,
                    excluded_by_predicate: reader.view().sentence_count() - row.sentence_count,
                    ..ScopeUniverse::default()
                },
                unavailable_metadata_keys: Vec::new(),
            });
        }
    }
    Err(CliError::InvalidArgs(format!(
        "no `corpus.document` {document} in the selected analysis"
    )))
}

/// Builds the scope report a completion record carries.
///
/// The `basis` is the load-bearing field. A prepared run's universe is
/// precomputed from the whole artifact and does not shrink when the run stops
/// early, so it stays `Corpus`. A direct run's counts are whatever its reader
/// observed — and the reader crosses document boundaries to fill a batch while
/// the runner can stop inside an earlier partition, so once a run is limited
/// those counts are neither the corpus nor the matched prefix.
pub(crate) fn build_scope_report(
    clause: Option<&ScopeClause>,
    prepared: Option<&ScopeResolution>,
    counts: ScopeCounts,
    limited: bool,
) -> Option<ScopeReport> {
    let clause = clause?;
    if let Some(resolved) = prepared {
        return Some(ScopeReport {
            clause: clause.source().to_owned(),
            basis: ScopeBasis::Corpus,
            documents: resolved.documents,
            sentences: resolved.sentences,
        });
    }
    Some(ScopeReport {
        clause: clause.source().to_owned(),
        basis: if limited {
            ScopeBasis::ObservedPrefix
        } else {
            ScopeBasis::Corpus
        },
        documents: counts.documents,
        sentences: counts.sentences,
    })
}

pub(crate) fn document_values(
    provenance: &lingrep_corpus::BlockingProvenance,
    key: &str,
    merge_fan_in: usize,
    budget: std::sync::Arc<lingrep_core::spill::TempBudget>,
    cancellation: &lingrep_core::execution::CancellationFlag,
) -> Result<lingrep_corpus::MetadataIndex, CliError> {
    use lingrep_core::corpus::{MetadataScalar, MetadataValue};
    let name = key
        .strip_prefix("@document.")
        .expect("--by-metadata names a @document key");
    let mut documents = lingrep_corpus::MetadataIndex::new(
        crate::summary::metadata_policy(crate::summary::resident_keys(), merge_fan_in),
        budget,
        cancellation.clone(),
    )
    .map_err(CliError::Aggregation)?;
    let mut pages = provenance.view().document_metadata_pages();
    while let Some(page) = provenance.block_on(pages.next_page())? {
        for row in page {
            let metadata = lingrep_corpus::scope_resolution::document_metadata(&row)
                .map_err(|error| CliError::Corpus(error.message))?;
            let values = match metadata.iter().find(|(candidate, _)| candidate == name) {
                None => Vec::new(),
                Some((_, MetadataValue::Scalar(scalar))) => vec![scalar.comparison_text()],
                Some((_, MetadataValue::Scalars(list))) => {
                    list.iter().map(MetadataScalar::comparison_text).collect()
                }
                Some((_, MetadataValue::Opaque(_))) => {
                    return Err(CliError::InvalidArgs(format!(
                        "--by-metadata {key}: document {} has a value that is neither a scalar \
                         nor a list of scalars",
                        row.document_id.get()
                    )));
                }
            };
            let end = row
                .first_sentence
                .checked_add(row.sentence_count)
                .ok_or_else(|| CliError::Corpus("document sentence range overflow".into()))?;
            documents
                .add_document(row.document_id.get(), row.first_sentence..end, values)
                .map_err(CliError::Aggregation)?;
        }
    }
    Ok(documents)
}

pub(crate) fn read_sentence_exclusions(
    path: &std::path::Path,
    artifact: &lingrep_corpus::CorpusArtifact,
) -> Result<
    (
        std::sync::Arc<roaring::RoaringTreemap>,
        crate::protocol::query::SentenceExclusionsReport,
    ),
    CliError,
> {
    use crate::protocol::query::SentenceExclusionsReport;

    let exclusions = lingrep_corpus::SentenceExclusions::read(path, artifact).map_err(|error| {
        CliError::InvalidArgs(format!("--exclude-sentences {}: {error}", path.display()))
    })?;
    let report = SentenceExclusionsReport {
        file_digest: exclusions.file_digest.to_hex().to_string(),
        listed_sentences: exclusions.ordinals.len(),
    };
    Ok((exclusions.ordinals, report))
}
