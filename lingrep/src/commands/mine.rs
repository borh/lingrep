use std::io::{self, Write};

use lingrep_core::token_match::AttributeKey;
use lingrep_corpus::CorpusArtifact;
use lingrep_corpus::mining::{
    ClassProjection, LexicalProjection, MiningCorpus, MiningError, MiningShape, MiningTopology,
    MiningWindowPositionBasis, MiningWindows, PooledMiningRequest, stage_mining_with_windows,
};

use crate::cli::{MineArgs, MineSignificanceArgs};
use crate::error::{CliError, FailureCode};
use crate::presentation::OutputMode;
use crate::protocol::{window_counts::WindowPositionBasis, write_jsonl};
use crate::terminal::TerminalArbiter;

use super::CommandOutcome;
use super::query_scope::read_sentence_exclusions;
use super::query_support::build_worker_pool;

pub(super) fn run(
    args: &MineArgs,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    let mut attributes = args.attribute.iter().map(|key| {
        AttributeKey::new(key).map_err(|error| CliError::InvalidArgs(error.to_string()))
    });
    let attribute = attributes
        .next()
        .ok_or_else(|| CliError::InvalidArgs("expected at least one --attribute".into()))??;
    let additional_attributes = attributes.collect::<Result<Vec<_>, _>>()?;
    for (option, count) in [
        ("--unit-map", args.unit_map.len()),
        ("--exclude-sentences", args.exclude_sentences.len()),
    ] {
        if count != 0 && count != args.corpus.len() {
            return Err(CliError::InvalidArgs(format!(
                "supply one {option} per --corpus in the same order, or omit {option}"
            )));
        }
    }
    let artifacts = args
        .corpus
        .iter()
        .map(|path| CorpusArtifact::open(path).map_err(|error| CliError::from(error).at_path(path)))
        .collect::<Result<Vec<_>, _>>()?;
    let inputs = artifacts
        .iter()
        .enumerate()
        .map(|(index, artifact)| {
            let exclusions = args
                .exclude_sentences
                .get(index)
                .map(|path| read_sentence_exclusions(path, artifact).map(|(ordinals, _)| ordinals))
                .transpose()?;
            Ok(MiningCorpus {
                artifact,
                unit_map: args.unit_map.get(index).map(std::path::PathBuf::as_path),
                exclusions,
            })
        })
        .collect::<Result<Vec<_>, CliError>>()?;
    let lexical = args
        .lexical_attribute
        .as_deref()
        .zip(args.lexical_values.as_deref())
        .map(|(key, values)| {
            let parse_key = |key: &str| {
                AttributeKey::new(key).map_err(|error| CliError::InvalidArgs(error.to_string()))
            };
            Ok::<_, CliError>(LexicalProjection {
                attribute: parse_key(key)?,
                by: args.lexical_by.as_deref().map(parse_key).transpose()?,
                values,
            })
        })
        .transpose()?;
    let class_keys = args
        .class_key
        .iter()
        .map(|key| AttributeKey::new(key).map_err(|error| CliError::InvalidArgs(error.to_string())))
        .collect::<Result<Vec<_>, _>>()?;
    let request = PooledMiningRequest {
        lexical,
        classes: args.class_labels.as_deref().map(|labels| ClassProjection {
            keys: &class_keys,
            labels,
        }),
        sequences: args.sequences.as_deref(),
        max_sequence_list_bytes: args.max_sequence_list_bytes,
        destination: &args.output,
        attribute,
        max_width: args.max_width,
        min_support: args.min_support,
        bitmaps: args.bitmaps,
        include_units: args.include_units.as_deref(),
        max_temp_bytes: args.max_temp_bytes,
    };
    let staged = stage_mining_with_windows(
        &inputs,
        request,
        MiningShape {
            additional_attributes: &additional_attributes,
            topology: if args.dependency_subtrees {
                MiningTopology::DependencySubtree
            } else if let Some(max_gap) = std::num::NonZeroU16::new(args.max_gap) {
                MiningTopology::Gapped { max_gap }
            } else {
                MiningTopology::Contiguous
            },
        },
        args.by_window.map(|size| MiningWindows {
            size,
            position_basis: match args.window_position_basis {
                Some(WindowPositionBasis::AllTokens) => MiningWindowPositionBasis::AllTokens,
                Some(WindowPositionBasis::AdmittedTokens) | None => {
                    MiningWindowPositionBasis::AdmittedTokens
                }
            },
        }),
        build_worker_pool(args.workers)?,
        terminal.cancellation(),
    );
    if terminal.cancellation().is_cancelled() {
        return Ok(CommandOutcome::Cancelled);
    }
    let staged = staged.map_err(mining_error)?;
    if !terminal.try_claim_completion() {
        return Ok(CommandOutcome::Cancelled);
    }
    let manifest = staged.publish().map_err(mining_error)?;
    let mut writer = io::stdout().lock();
    if output == OutputMode::Jsonl {
        write_jsonl(&mut writer, &manifest).map_err(|error| CliError::CommandFailure {
            code: FailureCode::PublicationCommittedOutputFailed,
            message: format!(
                "mining bundle was committed but its status record could not be written: {error}"
            ),
        })?;
    } else {
        let action = if args.sequences.is_some() {
            "counted"
        } else {
            "mined"
        };
        let shape = if args.dependency_subtrees {
            "subtree"
        } else {
            "sequence"
        };
        let result = if args.by_window.is_some() {
            writeln!(
                writer,
                "{action} {} {shape}(s) by document window",
                manifest.pattern_count()
            )
        } else {
            writeln!(
                writer,
                "{action} {} {shape}(s) across {} support unit(s)",
                manifest.pattern_count(),
                manifest.unit_count(),
            )
        };
        match result {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                return Ok(CommandOutcome::DisplayClosed);
            }
            Err(error) => return Err(CliError::stdout(error)),
        }
    }
    Ok(CommandOutcome::Success)
}

pub(super) fn significance(
    args: &MineSignificanceArgs,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    use lingrep_corpus::mining::significance::{SignificanceRequest, Statistic, stage};

    let statistic = match args.statistic {
        crate::cli::MineStatistic::NormalZ if args.testability_cut.is_some() => {
            return Err(CliError::InvalidArgs(
                "--testability-cut requires --statistic pearson-iii".into(),
            ));
        }
        crate::cli::MineStatistic::NormalZ => Statistic::NormalZ,
        crate::cli::MineStatistic::PearsonIii => Statistic::PearsonIii {
            testability_cut: args.testability_cut,
        },
    };
    let pool = build_worker_pool(args.workers)?;
    let staged = stage(
        SignificanceRequest {
            bundle: &args.bundle,
            unit_labels: &args.unit_labels,
            destination: &args.output,
            permutations: args.permutations,
            seed: args.seed,
            alpha: args.alpha,
            statistic,
        },
        &pool,
        terminal.cancellation(),
    );
    if terminal.cancellation().is_cancelled() {
        return Ok(CommandOutcome::Cancelled);
    }
    let staged = staged.map_err(mining_error)?;
    if !terminal.try_claim_completion() {
        return Ok(CommandOutcome::Cancelled);
    }
    let patterns = staged.pattern_count();
    let manifest = staged.publish().map_err(mining_error)?;
    let mut writer = io::stdout().lock();
    if output == OutputMode::Jsonl {
        write_jsonl(&mut writer, &manifest).map_err(|error| CliError::CommandFailure {
            code: FailureCode::PublicationCommittedOutputFailed,
            message: format!(
                "significance bundle was committed but its status record could not be written: {error}"
            ),
        })?;
    } else {
        match writeln!(
            writer,
            "tested {patterns} pattern(s) over {} permutation(s)",
            args.permutations
        ) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                return Ok(CommandOutcome::DisplayClosed);
            }
            Err(error) => return Err(CliError::stdout(error)),
        }
    }
    Ok(CommandOutcome::Success)
}

fn mining_error(error: MiningError) -> CliError {
    match error {
        MiningError::Argument(message) => CliError::InvalidArgs(message),
        MiningError::Io(error) => CliError::Io(error),
        MiningError::Input { path, source } => CliError::InputIo { path, source },
        MiningError::Corpus(error) => error.into(),
        MiningError::Execution(error) => error.into(),
        MiningError::Publication(error) => CliError::MiningPublication(error),
    }
}
