//! ling: CLI frontend for pattern matching

pub(crate) mod attribute_binding;
mod bccwj_seam;
pub(crate) mod catalog_input;
pub mod cli;
pub mod cli_surface;
pub mod commands;
pub mod corpus_mode;
mod corpus_store;
pub mod dictionary_binding;
pub mod direct_source;
pub mod error;
pub mod examples;
mod interactive_execution;
pub mod manpages;
pub mod open_files;
pub mod output;
pub mod packaged_dictionaries;
pub mod pattern_reference;
pub(crate) mod policy_report;
mod prepared_source;
pub mod presentation;
pub mod protocol;
use lingrep_cli_common::release_download;
mod descending_count;
mod section_diagnostics;
mod soranoha_seam;
mod standoff;
pub mod summary;
pub mod terminal;
pub mod tui;
mod window_summary;
mod word_vectors;

pub use cli::Cli;
pub use error::CliError;
pub use protocol::write_jsonl;
mod analyzer_selection;

#[cfg(unix)]
mod external_analyzer;

#[cfg(test)]
fn run_isolated_test(module: &str, test: &str) {
    let temporary = tempfile::tempdir().unwrap();
    let module = module.split_once("::").unwrap().1;
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .env("TMPDIR", temporary.path())
        .args(["--ignored", "--exact"])
        .arg(format!("{module}::{test}"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
