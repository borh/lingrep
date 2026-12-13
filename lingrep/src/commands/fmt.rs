use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use lingrep_cli_common::SafeText;
use lingrep_core::fsm::{
    CompileLimits, PatternSource, RewriteMode, format_pattern_source, normalize_expanded_pattern,
    rewrite_pattern_source,
};

use super::CommandOutcome;
use crate::cli::FmtArgs;
use crate::error::CliError;
use crate::presentation::OutputMode;

pub(super) fn run(args: &FmtArgs, output: OutputMode) -> Result<CommandOutcome, CliError> {
    match output {
        OutputMode::Human => {}
        OutputMode::Jsonl | OutputMode::Tsv => {
            return Err(CliError::UnsupportedOutput {
                command: "fmt",
                output: if output == OutputMode::Jsonl {
                    "json"
                } else {
                    "tsv"
                },
            });
        }
    }
    let limits = CompileLimits::default();
    let stdin = args.file == Path::new("-");
    let name = if stdin {
        "<stdin>".into()
    } else {
        args.file.to_string_lossy()
    };
    let mut bytes = Vec::new();
    let limit = limits.max_source_bytes().saturating_sub(name.len());
    let read = if stdin {
        io::stdin()
            .lock()
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
    } else {
        File::open(&args.file).and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
    };
    read.map_err(|source| CliError::InputIo {
        path: args.file.clone(),
        source,
    })?;
    if bytes.len() > limit {
        return Err(CliError::PatternParse(format!(
            "{name}: pattern source exceeds {limit} bytes"
        )));
    }
    let source = String::from_utf8(bytes)
        .map_err(|_| CliError::PatternParse(format!("{name}: pattern source must be UTF-8")))?;

    let input = PatternSource::named(name.as_ref(), &source);
    if let Some(pattern) = &args.expand {
        let expanded = normalize_expanded_pattern(input, limits, pattern)
            .map_err(|error| CliError::PatternParse(error.to_string()))?;
        io::stdout()
            .lock()
            .write_all(expanded.as_bytes())
            .map_err(CliError::stdout)?;
        return Ok(CommandOutcome::Success);
    }
    let formatted = if args.simplify || args.normalize {
        let mode = if args.normalize {
            RewriteMode::Normalize
        } else {
            RewriteMode::Simplify
        };
        rewrite_pattern_source(input, limits, mode).map(|(output, _)| output)
    } else {
        format_pattern_source(input, limits)
    }
    .map_err(|error| CliError::PatternParse(format!("{name}: {error}")))?;
    if args.check {
        if formatted.changed {
            writeln!(
                io::stderr().lock(),
                "Formatting would change {}",
                SafeText::from_untrusted(&name)
            )?;
            return Ok(CommandOutcome::Failure);
        }
    } else {
        io::stdout()
            .lock()
            .write_all(formatted.source.as_bytes())
            .map_err(CliError::stdout)?;
    }
    Ok(CommandOutcome::Success)
}
