use std::io::{self, Write as _};

use lingrep_cli_common::{SafeText, corpus_names::Line};
use lingrep_corpus::CorpusArtifact;
use serde_json::{Value, json};

use crate::cli::CorpusHistoryArgs;
use crate::error::CliError;
use crate::presentation::OutputMode;
use crate::protocol::inventory::{
    ComparisonStatus, CorpusComparison, CorpusComparisonField, CorpusHistoryEnvelope,
    CorpusHistoryEvent, CorpusResolution,
};
use crate::terminal::TerminalArbiter;

use super::CommandOutcome;

pub(super) fn run(
    args: &CorpusHistoryArgs,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    if output == OutputMode::Tsv {
        return Err(CliError::InvalidArgs(
            "corpus history requires human or JSONL output".into(),
        ));
    }
    let name = crate::corpus_store::Reference::parse(&args.name)
        .ok_or_else(|| CliError::InvalidArgs("expected a registered corpus name".into()))?
        .name;
    let rows = crate::corpus_store::history(&args.name)?;
    let mut writer = io::BufWriter::new(io::stdout().lock());
    if let Some(prefixes) = &args.compare {
        let [before, after] = prefixes.as_slice() else {
            return Err(CliError::InvalidArgs(
                "--compare requires two analysis identities".into(),
            ));
        };
        let select = |prefix: &str| {
            let mut found = rows
                .iter()
                .rev()
                .filter(|row| row.analysis.starts_with(prefix));
            let last = found.next().ok_or_else(|| {
                CliError::InvalidArgs(format!(
                    "corpus '{name}' has no recorded analysis starting with '{prefix}'"
                ))
            })?;
            if found.any(|row| row.analysis != last.analysis) {
                return Err(CliError::InvalidArgs(format!(
                    "'{prefix}' matches several analyses of corpus '{name}'"
                )));
            }
            Ok(last)
        };
        let before = select(before)?;
        let after = select(after)?;
        let runtime = tokio::runtime::Runtime::new().map_err(CliError::Io)?;
        let (before, left) = runtime.block_on(snapshot(&name, before, terminal))?;
        let (after, right) = runtime.block_on(snapshot(&name, after, terminal))?;
        if terminal.cancellation().is_cancelled() {
            return Ok(CommandOutcome::Cancelled);
        }
        let fields = [
            "source_identity",
            "analyzer",
            "dictionary_blake3",
            "token_schema",
            "annotations",
        ]
        .into_iter()
        .map(|field| {
            let before = left.as_ref().and_then(|fields| fields.get(field)).cloned();
            let after = right.as_ref().and_then(|fields| fields.get(field)).cloned();
            let comparison = match (&before, &after) {
                (Some(left), Some(right)) if left != right => ComparisonStatus::Changed,
                (Some(data), Some(_))
                    if field == "annotations"
                        && data["unlisted_spans"]
                            .as_u64()
                            .is_some_and(|count| count > 0) =>
                {
                    ComparisonStatus::Partial
                }
                (Some(_), Some(_)) => ComparisonStatus::Same,
                _ => ComparisonStatus::Unavailable,
            };
            CorpusComparisonField {
                field: field.into(),
                before,
                after,
                comparison,
            }
        })
        .collect();
        let comparison = CorpusComparison {
            before,
            after,
            fields,
        };
        if output == OutputMode::Jsonl {
            crate::protocol::write_jsonl(
                &mut writer,
                &CorpusHistoryEnvelope::new(CorpusHistoryEvent::Comparison(comparison)),
            )?;
        } else {
            write_resolution(&mut writer, &comparison.before)?;
            write_resolution(&mut writer, &comparison.after)?;
            for field in comparison.fields {
                let label = match field.comparison {
                    ComparisonStatus::Same => "same",
                    ComparisonStatus::Changed => "changed",
                    ComparisonStatus::Unavailable => "unavailable",
                    ComparisonStatus::Partial => "partial comparison",
                };
                writeln!(writer, "{}  {label}", field.field).map_err(CliError::stdout)?;
                if field.comparison != ComparisonStatus::Same {
                    for (side, value) in [("before", field.before), ("after", field.after)] {
                        if let Some(value) = value {
                            writeln!(
                                writer,
                                "  {side}  {}",
                                SafeText::from_untrusted(&value.to_string())
                            )
                            .map_err(CliError::stdout)?;
                        }
                    }
                }
            }
        }
    } else {
        for row in &rows {
            if terminal.cancellation().is_cancelled() {
                return Ok(CommandOutcome::Cancelled);
            }
            let resolution = resolution(&name, row);
            if output == OutputMode::Jsonl {
                crate::protocol::write_jsonl(
                    &mut writer,
                    &CorpusHistoryEnvelope::new(CorpusHistoryEvent::Resolution(resolution)),
                )?;
            } else {
                write_resolution(&mut writer, &resolution)?;
            }
        }
    }
    writer.flush().map_err(CliError::stdout)?;
    Ok(CommandOutcome::Success)
}

fn resolution<D>(name: &str, row: &Line<D>) -> CorpusResolution {
    let problem = row.verify(name).err();
    CorpusResolution {
        selector: format!("{name}@{}", row.analysis),
        at_unix_seconds: row.at_unix_seconds,
        analysis: row.analysis.clone(),
        artifact: row.artifact.clone(),
        available: problem.is_none(),
        problem,
    }
}

async fn snapshot<D>(
    name: &str,
    row: &Line<D>,
    terminal: &TerminalArbiter,
) -> Result<(CorpusResolution, Option<Value>), CliError> {
    let mut record = resolution(name, row);
    if !record.available || terminal.cancellation().is_cancelled() {
        return Ok((record, None));
    }
    let artifact = match CorpusArtifact::open(&row.artifact) {
        Ok(artifact)
            if lingrep_corpus::format_identity(artifact.analysis_identity().as_bytes())
                == row.analysis =>
        {
            artifact
        }
        Ok(_) => {
            record.available = false;
            record.problem = Some("the artifact analysis changed during comparison".into());
            return Ok((record, None));
        }
        Err(error) => {
            record.available = false;
            record.problem = Some(error.to_string());
            return Ok((record, None));
        }
    };
    let view = artifact.provenance_view().await?;
    let schema = artifact.token_schema()?;
    let analyzer = crate::protocol::query::AnalyzerRun::new(
        artifact.analyzer(),
        artifact.trust_class().address_component(),
        &schema,
    );
    let annotations = super::corpus::annotation_report(&artifact, &view, None, terminal).await?;
    Ok((
        record,
        Some(json!({
            "source_identity": lingrep_corpus::format_identity(artifact.source_identity().as_bytes()),
            "analyzer": artifact.analyzer(),
            "dictionary_blake3": lingrep_corpus::format_identity(artifact.dictionary_fingerprint()?.as_bytes()),
            "token_schema": analyzer.schema,
            "annotations": annotations,
        })),
    ))
}

fn write_resolution(writer: &mut impl io::Write, row: &CorpusResolution) -> Result<(), CliError> {
    writeln!(
        writer,
        "{}  {}  {}  {}",
        row.at_unix_seconds,
        SafeText::from_untrusted(&row.selector),
        SafeText::from_untrusted(&row.artifact.display().to_string()),
        SafeText::from_untrusted(row.problem.as_deref().unwrap_or("available")),
    )
    .map_err(CliError::stdout)
}
