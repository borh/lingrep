use std::io::{self, Write};

use lingrep_core::token_match::AttributeKey;
use lingrep_corpus::CorpusArtifact;
use lingrep_corpus::mining::{MiningError, MiningRequest, stage_mining};

use crate::cli::MineArgs;
use crate::error::{CliError, FailureCode};
use crate::presentation::OutputMode;
use crate::protocol::write_jsonl;
use crate::terminal::TerminalArbiter;

use super::CommandOutcome;
use super::query_scope::read_sentence_exclusions;
use super::query_support::build_worker_pool;

pub(super) fn run(
    args: &MineArgs,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    let attribute = AttributeKey::new(&args.attribute)
        .map_err(|error| CliError::InvalidArgs(error.to_string()))?;
    let artifact = CorpusArtifact::open(&args.corpus)
        .map_err(|error| CliError::from(error).at_path(&args.corpus))?;
    let exclusions = args
        .exclude_sentences
        .as_deref()
        .map(|path| read_sentence_exclusions(path, &artifact).map(|(ordinals, _)| ordinals))
        .transpose()?;
    let request = MiningRequest {
        destination: &args.output,
        attribute,
        max_width: args.max_width,
        min_support: args.min_support,
        unit_map: args.unit_map.as_deref(),
        bitmaps: args.bitmaps,
        exclusions,
        max_temp_bytes: args.max_temp_bytes,
    };
    let staged = stage_mining(
        &artifact,
        request,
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
        match writeln!(
            writer,
            "mined {} sequence(s) across {} support unit(s)",
            manifest.pattern_count(),
            manifest.unit_count(),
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
        MiningError::Corpus(error) => error.into(),
        MiningError::Execution(error) => error.into(),
        MiningError::Publication(error) => CliError::MiningPublication(error),
    }
}
