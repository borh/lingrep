//! The envelope shared by the derived sidecars, count tables and reading
//! sidecars: a versioned `header.json` carrying the key the sidecar was built
//! for, and publication from a staging directory.

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

use crate::publication::{PublicationError, StagingDirectory};

pub(crate) const HEADER: &str = "header.json";

#[derive(Debug)]
pub(crate) enum EnvelopeError {
    Io(std::io::Error),
    Header(serde_json::Error),
    UnsupportedFormat {
        path: PathBuf,
        found: String,
        version: u32,
    },
    KeyMismatch {
        path: PathBuf,
        field: &'static str,
        expected: String,
        found: String,
    },
    DestinationExists(PathBuf),
    Publication(PublicationError),
}

// The public errors have distinct diagnostics and recovery instructions.
macro_rules! envelope_conversion {
    ($error:ty) => {
        impl From<EnvelopeError> for $error {
            fn from(error: EnvelopeError) -> Self {
                match error {
                    EnvelopeError::Io(error) => Self::Io(error),
                    EnvelopeError::Header(error) => Self::Header(error),
                    EnvelopeError::UnsupportedFormat {
                        path,
                        found,
                        version,
                    } => Self::UnsupportedFormat {
                        path,
                        found,
                        version,
                    },
                    EnvelopeError::KeyMismatch {
                        path,
                        field,
                        expected,
                        found,
                    } => Self::KeyMismatch {
                        path,
                        field,
                        expected,
                        found,
                    },
                    EnvelopeError::DestinationExists(path) => Self::DestinationExists(path),
                    EnvelopeError::Publication(error) => Self::Publication(error),
                }
            }
        }
    };
}

envelope_conversion!(crate::CountTableError);
envelope_conversion!(crate::ReadingSidecarError);

/// A sidecar's `(field name, spelled value)` pairs, compared in order.
pub(crate) type KeyFields<const N: usize> = [(&'static str, String); N];

#[derive(serde::Deserialize)]
struct HeaderVersion {
    format: String,
    version: u32,
}

/// Reads the header of the sidecar at `path`, rejecting any `format` and
/// `version` other than the given ones before reading the rest of it.
pub(crate) fn read_header<H: DeserializeOwned>(
    path: &Path,
    format: &str,
    version: u32,
) -> Result<H, EnvelopeError> {
    let bytes = std::fs::read(path.join(HEADER)).map_err(EnvelopeError::Io)?;
    let recorded: HeaderVersion = serde_json::from_slice(&bytes).map_err(EnvelopeError::Header)?;
    if recorded.format != format || recorded.version != version {
        return Err(EnvelopeError::UnsupportedFormat {
            path: path.to_path_buf(),
            found: recorded.format,
            version: recorded.version,
        });
    }
    serde_json::from_slice(&bytes).map_err(EnvelopeError::Header)
}

/// The first field whose values differ, as `(name, expected, found)`.
pub(crate) fn first_difference<const N: usize>(
    expected: KeyFields<N>,
    found: KeyFields<N>,
) -> Option<(&'static str, String, String)> {
    expected
        .into_iter()
        .zip(found)
        .find(|((_, expected), (_, found))| expected != found)
        .map(|((field, expected), (_, found))| (field, expected, found))
}

/// Fails with the first field of `found` that differs from `expected`.
pub(crate) fn check_key<const N: usize>(
    path: &Path,
    expected: KeyFields<N>,
    found: KeyFields<N>,
) -> Result<(), EnvelopeError> {
    match first_difference(expected, found) {
        Some((field, expected, found)) => Err(EnvelopeError::KeyMismatch {
            path: path.to_path_buf(),
            field,
            expected,
            found,
        }),
        None => Ok(()),
    }
}

/// Renames `staging` to `destination` without replacing anything there and
/// returns the published size in bytes.
pub(crate) fn publish(
    staging: &mut StagingDirectory,
    destination: &Path,
) -> Result<u64, EnvelopeError> {
    staging.publish(destination).map_err(|error| match error {
        PublicationError::DestinationExists { path } => EnvelopeError::DestinationExists(path),
        error => EnvelopeError::Publication(error),
    })
}
