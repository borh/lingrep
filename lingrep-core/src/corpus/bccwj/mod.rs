//! BCCWJ distribution reader over `C-XML/` zipped entries and `DOC/` context tables.
//!
//! The `DOC/` context tables affect emitted document metadata and therefore form part
//! of the corpus source identity.

pub mod discovery;
pub mod metadata;
pub mod xml;

pub use crate::corpus::zip::{zip_entries, zip_entry_names, zip_file_stat};

pub use discovery::{BccwEvents, BccwjInventory, BccwjMetadataLock, BccwjZip, basename_from_entry};
pub use metadata::{BccwjBuildNotes, BccwjMetadata, DocMetadata, Sampling, Subcorpus};
pub use xml::{BccwjDocument, parse_entry};

/// Opens a BCCWJ zip archive over an open file handle.
pub fn open_zip_archive(
    file: std::fs::File,
) -> std::io::Result<zip::ZipArchive<std::io::BufReader<std::fs::File>>> {
    zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|err| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, format!("bccwj zip: {err}"))
    })
}

use std::collections::BTreeMap;

/// NDC9 notation and ordered labels.
///
/// # Provenance
///
/// Source: NDC9 (日本十進分類法第9版) Linked Data, produced by the JLA
/// classification committee and NDL joint research and published under
/// CC-BY (<https://www.jla.or.jp/committees/bunrui/ndc-data/>). It reached this
/// tree via the `corpus-utils` checkout's `data/ndc9.edn.xz` (itself derived
/// from the JLA `ndc9.ttl`).
///
/// # Regeneration
///
/// ```text
/// xz -dc <corpus-utils>/data/ndc9.edn.xz \
///   | cargo run -p lingrep-core --example generate-ndc9-tsv -- - \
///       lingrep-core/src/corpus/bccwj/data/ndc9.tsv
/// ```
///
/// | fact | value |
/// |---|---|
/// | source (decompressed EDN) BLAKE3 | `19bd146ee793b346284990f7a888aa0809579377a1815fdc61d0c8983eaf9295` |
/// | output TSV BLAKE3 | `4068ab3c01d08c2366e5b837790f3691cd96598fcda77b38069d7c58865bbb0f` |
/// | rows | 12,387 |
/// | labels | 46,232 |
///
static NDC9_TSV: &str = include_str!("data/ndc9.tsv");

/// Parsed NDC9 table; empty labels at heading gaps are preserved verbatim so
/// gap notations derive the same `category` as the reference table.
static NDC9: std::sync::LazyLock<BTreeMap<String, Vec<String>>> = std::sync::LazyLock::new(|| {
    NDC9_TSV
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let notation = fields.next()?;
            let labels = fields.map(String::from).collect();
            (!notation.is_empty()).then_some((notation.to_owned(), labels))
        })
        .collect()
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checked_in_table_matches_the_pinned_shape() {
        assert_eq!(NDC9.len(), 12_387);
        assert_eq!(NDC9["913"], vec!["日本文学", "小説", "物語"]);
        assert_eq!(NDC9["91"], vec!["日本文学（綱目）"]);
        assert_eq!(NDC9["440.14"].len(), 5);
        assert!(NDC9["440.14"][2].is_empty());
    }
}
