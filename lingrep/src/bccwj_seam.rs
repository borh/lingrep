//! Streams BCCWJ inventories for direct queries, prepared builds and corpus commands.

use std::io;
use std::path::{Path, PathBuf};

use blake3::Hasher;
use lingrep_core::corpus::bccwj::{BccwjInventory, BccwjMetadataLock, BccwjZip};
use lingrep_core::corpus::{CorpusEvent, DiscoveryReport, MarkdownDiagnostics, SourceDocument};
use lingrep_corpus::SourceObservation;

use crate::direct_source::{OrderedInventoryObservation, identity_io_error};

/// Walks one BCCWJ distribution's zip files once in inventory order.
///
/// Each emitted [`SourceDocument`] sets `ordinal` to its [`Self::zip_for`] index and
/// `target_group_ordinal == ordinal` (each zip is a distinct physical file; see
/// [`bccwj_inventory_summary`]).
pub(crate) struct BccwjCursor {
    zips: Vec<BccwjZip>,
    next: usize,
}

impl BccwjCursor {
    pub(crate) fn new(zips: Vec<BccwjZip>) -> Self {
        Self { zips, next: 0 }
    }

    pub(crate) fn next_document(&mut self) -> Option<SourceDocument> {
        let zip = self.zips.get(self.next)?;
        let ordinal = self.next as u64;
        self.next += 1;
        Some(SourceDocument {
            ordinal,
            logical_name: zip.logical_name.clone(),
            path: zip.path.clone(),
            target_group_ordinal: ordinal,
            external_target: false,
        })
    }

    /// Returns the zip corresponding to `document.ordinal`, or an error if the ordinal is outside
    /// this inventory.
    pub(crate) fn zip_for(&self, document: &SourceDocument) -> io::Result<&BccwjZip> {
        usize::try_from(document.ordinal)
            .ok()
            .and_then(|index| self.zips.get(index))
            .ok_or_else(|| {
                io::Error::other(format!(
                    "bccwj document ordinal {} is outside this inventory",
                    document.ordinal
                ))
            })
    }

    /// The discovery report over the whole inventory, drained or not.
    pub(crate) fn report(&self) -> DiscoveryReport {
        let (inventory, ordered_inventory_digest) =
            bccwj_inventory_summary(self.zips.iter().map(|zip| zip.logical_name.as_str()));
        DiscoveryReport {
            inventory,
            configured_limits: Default::default(),
            observed: Default::default(),
            ordered_inventory_digest,
        }
    }
}

/// Shared per-run state for opening zips from one BCCWJ distribution.
pub(crate) struct BccwjStream {
    root: PathBuf,
    /// Built once on the first zip and shared by every later one.
    metadata: BccwjMetadataLock,
    /// Per-C-XML-entry byte limit (`max_input_record_bytes`).
    record_limit: usize,
}

impl BccwjStream {
    pub(crate) fn new(root: PathBuf, record_limit: usize) -> Self {
        Self {
            root,
            metadata: BccwjMetadataLock::default(),
            record_limit,
        }
    }

    /// Opens one zip on a single file handle, hashes it for source identity, rewinds, and streams
    /// its C-XML entries as `DocumentStart` events.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be opened or stat-ed, `source` or `inventory` rejects
    /// it, or the zip is unreadable.
    pub(crate) fn open(
        &self,
        source: &SourceObservation,
        inventory: Option<&mut OrderedInventoryObservation>,
        zip: &BccwjZip,
    ) -> io::Result<Box<dyn Iterator<Item = io::Result<CorpusEvent>> + Send>> {
        use std::io::Seek;

        let mut file = std::fs::File::open(&zip.path)?;
        let integrity = lingrep_core::corpus::bccwj::zip_file_stat(&file)?;
        if let Some(inventory) = inventory {
            inventory
                .observe(&zip.logical_name)
                .map_err(identity_io_error)?;
        }
        let mut hasher =
            crate::direct_source::HashingReader::new(&file, source.clone(), &zip.logical_name)
                .map_err(identity_io_error)?;
        io::copy(&mut hasher, &mut io::sink())?;
        file.rewind()?;
        let events = lingrep_core::corpus::bccwj::BccwEvents::new(
            file,
            zip,
            &self.root,
            self.metadata.clone(),
            integrity,
            self.record_limit,
        )?;
        Ok(Box::new(events))
    }

    /// Opens a zip as in [`Self::open`] and forwards each sentence's active labels to `diagnostics`.
    pub(crate) fn open_observing_labels(
        &self,
        source: &SourceObservation,
        inventory: Option<&mut OrderedInventoryObservation>,
        zip: &BccwjZip,
        diagnostics: &MarkdownDiagnostics,
    ) -> io::Result<Box<dyn Iterator<Item = io::Result<CorpusEvent>> + Send>> {
        let events = self.open(source, inventory, zip)?;
        Ok(Box::new(LabelObserving {
            inner: events,
            diagnostics: diagnostics.clone(),
        }))
    }
}

struct LabelObserving<I> {
    inner: I,
    diagnostics: MarkdownDiagnostics,
}

impl<I> Iterator for LabelObserving<I>
where
    I: Iterator<Item = io::Result<CorpusEvent>>,
{
    type Item = io::Result<CorpusEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        let event = self.inner.next()?;
        if let Ok(CorpusEvent::Sentence { active_labels, .. }) = &event {
            for label in active_labels.as_ref() {
                self.diagnostics.observe_label(label);
            }
        }
        Some(event)
    }
}

/// Computes discovery statistics (one target per zip, zero aliases) and the `discovery_digest`
/// over `zip_names` in registration order.
///
/// Frames each logical name as a little-endian `u64` byte length followed by UTF-8 bytes,
/// matching `CorpusBuilder::finish_guarded` and `validate_ordered_inventory`.
pub(crate) fn bccwj_inventory_summary<'a>(
    zip_names: impl IntoIterator<Item = &'a str>,
) -> (lingrep_core::corpus::InventoryStats, [u8; 32]) {
    let mut hasher = Hasher::new();
    let mut documents = 0_u64;
    for name in zip_names {
        hasher.update(&(name.len() as u64).to_le_bytes());
        hasher.update(name.as_bytes());
        documents = documents.saturating_add(1);
    }
    let digest = *hasher.finalize().as_bytes();
    (
        lingrep_core::corpus::InventoryStats {
            documents,
            distinct_targets: documents,
            alias_documents: 0,
            max_target_multiplicity: documents.min(1),
            external_targets: 0,
        },
        digest,
    )
}

/// Observes BCCWJ `DOC/` context files in byte-sorted inventory order before the first zip's
/// `begin_source`.
///
/// # Errors
///
/// Returns an error if a context file is outside `root`, unreadable, or rejected by `observation`.
pub(crate) fn observe_bccwj_context_files(
    inventory: &BccwjInventory,
    root: &Path,
    observation: &SourceObservation,
) -> io::Result<()> {
    for path in &inventory.context_files {
        let logical_name = path
            .strip_prefix(root)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "bccwj context file {} is not under the root",
                        path.display()
                    ),
                )
            })?
            .to_string_lossy()
            .into_owned();
        let bytes = std::fs::read(path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("bccwj context file {}: {error}", path.display()),
            )
        })?;
        observation
            .observe_context_file(&logical_name, &bytes)
            .map_err(identity_io_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_reads_the_inventory_in_order_validates_against_the_report() {
        let names = [
            "C-XML/FIXED/LB/LB.zip",
            "C-XML/FIXED/PN/PN.zip",
            "C-XML/VARIABLE/OY/OY.zip",
        ];
        let report = BccwjCursor::new(names.iter().copied().map(zip).collect()).report();

        let mut read_in_order = OrderedInventoryObservation::default();
        for name in names {
            read_in_order.observe(name).expect("observe");
        }
        crate::direct_source::validate_ordered_inventory(&read_in_order, &report)
            .expect("a run that read the inventory in order validates");

        let mut read_reordered = OrderedInventoryObservation::default();
        for name in [names[1], names[0], names[2]] {
            read_reordered.observe(name).expect("observe");
        }
        crate::direct_source::validate_ordered_inventory(&read_reordered, &report)
            .expect_err("a reordered read must not validate against the discovered inventory");
    }

    fn zip(logical: &str) -> BccwjZip {
        BccwjZip {
            path: PathBuf::from("/dist").join(logical),
            logical_name: logical.to_owned(),
            sampling: lingrep_core::corpus::bccwj::Sampling::Fixed,
            subcorpus: lingrep_core::corpus::bccwj::Subcorpus::LB,
        }
    }

    #[test]
    fn the_cursor_hands_out_each_zip_once_as_its_own_target() {
        let names = ["C-XML/FIXED/LB/LB.zip", "C-XML/FIXED/PN/PN.zip"];
        let mut cursor = BccwjCursor::new(names.iter().copied().map(zip).collect());

        let first = cursor.next_document().expect("first zip");
        let second = cursor.next_document().expect("second zip");
        assert!(cursor.next_document().is_none(), "the inventory is drained");

        for (ordinal, document) in [&first, &second].into_iter().enumerate() {
            assert_eq!(document.ordinal, ordinal as u64);
            assert_eq!(document.target_group_ordinal, document.ordinal);
            assert!(!document.external_target);
            assert_eq!(document.logical_name, names[ordinal]);
        }
    }

    #[test]
    fn zip_for_resolves_document_by_ordinal_after_cursor_advances() {
        let mut cursor = BccwjCursor::new(vec![
            zip("C-XML/FIXED/LB/LB.zip"),
            zip("C-XML/FIXED/PN/PN.zip"),
        ]);
        let first = cursor.next_document().expect("first zip");
        let _second = cursor.next_document().expect("second zip");
        assert_eq!(
            cursor.zip_for(&first).expect("zip").logical_name,
            "C-XML/FIXED/LB/LB.zip"
        );

        let mut stranger = first.clone();
        stranger.ordinal = 7;
        let error = cursor.zip_for(&stranger).expect_err("not from this cursor");
        assert!(
            error.to_string().contains("outside this inventory"),
            "{error}"
        );
    }

    #[test]
    fn the_report_is_the_same_whenever_it_is_taken() {
        let mut cursor = BccwjCursor::new(vec![
            zip("C-XML/FIXED/LB/LB.zip"),
            zip("C-XML/FIXED/PN/PN.zip"),
        ]);
        let before = cursor.report();
        while cursor.next_document().is_some() {}
        let after = cursor.report();
        assert_eq!(before.inventory, after.inventory);
        assert_eq!(
            before.ordered_inventory_digest,
            after.ordered_inventory_digest
        );
        assert_eq!(after.inventory.documents, 2);
        assert_eq!(after.inventory.distinct_targets, 2);
        assert_eq!(after.inventory.alias_documents, 0);
    }
}
