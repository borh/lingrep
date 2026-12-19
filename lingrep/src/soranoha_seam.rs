//! Opens a Soranoha bulk archive on one file handle, hashes it for source identity, and streams
//! its works.
//!
//! File metadata captured before hashing is re-checked at end of stream; runs that terminate early
//! do not reach the end-of-stream check.

use std::fs::File;
use std::io::{self, Seek};
use std::path::PathBuf;

use lingrep_core::corpus::SourceDocument;
use lingrep_core::corpus::soranoha::SoranohaEvents;
use lingrep_core::corpus::structured::CorpusEvent;
use lingrep_core::corpus::zip::{ZipFileStat, zip_file_stat};
use lingrep_corpus::SourceObservation;

use crate::direct_source::{HashingReader, OrderedInventoryObservation, identity_io_error};

/// Opens `document` on one handle, hashes it into `source`, rewinds, and returns an
/// integrity-checked event iterator.
///
/// # Errors
///
/// Returns an error if the file cannot be opened or stat-ed, `source` or `inventory` rejects it,
/// or the archive is unreadable.
pub(crate) fn open(
    source: &SourceObservation,
    inventory: Option<&mut OrderedInventoryObservation>,
    document: &SourceDocument,
    record_limit: usize,
    tei: bool,
) -> io::Result<Box<dyn Iterator<Item = io::Result<CorpusEvent>> + Send>> {
    let mut file = File::open(&document.path)?;
    let integrity = zip_file_stat(&file)?;
    if let Some(inventory) = inventory {
        inventory
            .observe(&document.logical_name)
            .map_err(identity_io_error)?;
    }
    let mut hasher = HashingReader::new(&file, source.clone(), &document.logical_name)
        .map_err(identity_io_error)?;
    io::copy(&mut hasher, &mut io::sink())?;
    file.rewind()?;
    let events = if tei {
        SoranohaEvents::new_tei(file, document.logical_name.clone(), record_limit)?
    } else {
        SoranohaEvents::new(file, document.logical_name.clone(), record_limit)?
    };
    Ok(Box::new(IntegrityChecked {
        events,
        path: document.path.clone(),
        name: document.logical_name.clone(),
        expected: integrity,
        verified: false,
    }))
}

struct IntegrityChecked {
    events: SoranohaEvents<File>,
    path: PathBuf,
    name: String,
    expected: ZipFileStat,
    verified: bool,
}

impl Iterator for IntegrityChecked {
    type Item = io::Result<CorpusEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(item) = self.events.next() {
            return Some(item);
        }
        if self.verified {
            return None;
        }
        self.verified = true;
        let after = File::open(&self.path).and_then(|file| zip_file_stat(&file));
        match after {
            Ok(after) if after == self.expected => None,
            Ok(_) => Some(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "soranoha archive {} changed during the run; results were not published",
                    self.name
                ),
            ))),
            Err(error) => Some(Err(io::Error::new(
                error.kind(),
                format!(
                    "soranoha archive {} could not be re-checked after the run: {error}",
                    self.name
                ),
            ))),
        }
    }
}
