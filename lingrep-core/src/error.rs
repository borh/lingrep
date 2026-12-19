//! Errors shared across `lingrep-core` boundaries.

use std::io;
use std::path::PathBuf;

/// Library-level failure.
#[derive(thiserror::Error, Debug)]
pub enum PipelineError {
    #[error("Dictionary error: {0}")]
    Dictionary(String),

    /// I/O failure and the path being accessed.
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("Invalid data format: {0}")]
    InvalidData(String),
}

/// Lossy conversion into `io::ErrorKind::Other` for `io::Result` entry points.
///
/// Use `PipelineError` directly when structured error variants are required.
impl From<PipelineError> for io::Error {
    fn from(e: PipelineError) -> Self {
        io::Error::other(e)
    }
}
