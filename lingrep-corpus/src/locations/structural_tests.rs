// Exempt test/bench/example code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(
    clippy::string_slice,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::todo,
    clippy::unimplemented,
    clippy::unreachable,
    clippy::exit,
    clippy::unchecked_time_subtraction,
    clippy::unwrap_used
)]
use std::sync::Arc;

use lingrep_core::spill::TempBudget;
use tempfile::tempdir;

use super::{LocationWriter, MappedLocations};
use crate::{AnalysisIdentity, CorpusError, DocumentId, SentenceLocation};

fn analysis(seed: u8) -> AnalysisIdentity {
    AnalysisIdentity::from_bytes([seed; 32])
}

fn location_writer(path: &std::path::Path) -> LocationWriter {
    LocationWriter::create(path, Arc::new(TempBudget::new(u64::MAX))).unwrap()
}

fn location(
    sentence: u64,
    document_id: u64,
    document_ordinal: u64,
    document_sentence_ordinal: u64,
    source_name: &str,
) -> SentenceLocation {
    SentenceLocation {
        lookaround_divisions: None,
        source_metadata: None,
        corpus_sentence_ordinal: sentence,
        document_id: DocumentId::new(document_id),
        document_ordinal,
        document_sentence_ordinal,
        source_name: Arc::from(source_name),
    }
}

fn write_fixture(path: &std::path::Path, identity: AnalysisIdentity) {
    let mut writer = location_writer(path);
    writer.append(&location(0, 10, 0, 0, "first.md")).unwrap();
    writer.append(&location(1, 10, 0, 4, "first.md")).unwrap();
    writer.append(&location(2, 20, 1, 0, "second.md")).unwrap();
    writer.finish(identity).unwrap();
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

fn rewrite_directory_checksum(bytes: &mut [u8]) {
    let directory_offset = usize::try_from(read_u64(bytes, 72)).unwrap();
    let checksum = *blake3::hash(&bytes[directory_offset..]).as_bytes();
    bytes[96..128].copy_from_slice(&checksum);
}

#[test]
fn writer_creation_preserves_an_existing_location_file() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let original = b"already-published-locations";
    std::fs::write(&path, original).unwrap();

    assert!(matches!(
        LocationWriter::create(&path, Arc::new(TempBudget::new(u64::MAX))),
        Err(CorpusError::DestinationExists { .. })
    ));
    assert_eq!(std::fs::read(&path).unwrap(), original);
}

#[test]
fn mapped_locations_provide_random_access_and_document_names() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let identity = analysis(1);
    write_fixture(&path, identity);
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[0..8], b"LINGLOC1");
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 1);

    let mapped = MappedLocations::open(&path, &identity).unwrap();
    assert_eq!(mapped.sentence_count(), 3);
    assert_eq!(mapped.document_count(), 2);
    assert_eq!(mapped.sentence(1).unwrap().document_sentence_ordinal, 4);
    assert_eq!(
        mapped.sentence(2).unwrap().source_name.as_ref(),
        "second.md"
    );
    for ordinal in 1..3 {
        let previous = mapped.sentence(ordinal - 1).unwrap();
        assert_eq!(
            mapped.sentence_after(ordinal, Some(&previous)).unwrap(),
            mapped.sentence(ordinal).unwrap()
        );
    }
    assert_eq!(
        mapped.document_name(DocumentId::new(10)).unwrap(),
        "first.md"
    );
    let first = mapped.document_by_id(DocumentId::new(10)).unwrap();
    assert_eq!(first.document_ordinal, 0);
    assert_eq!(first.source_name, "first.md");
    let second = mapped.document_by_id(DocumentId::new(20)).unwrap();
    assert_eq!(second.document_ordinal, 1);
    assert_eq!(second.source_name, "second.md");
    assert!(mapped.document_by_id(DocumentId::new(1)).is_err());
    mapped.verify_integrity().unwrap();
}

#[test]
fn writer_rejects_new_document_ids_out_of_document_ordinal_order() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let mut writer = location_writer(&path);
    writer.append(&location(0, 20, 0, 0, "first.md")).unwrap();

    assert!(matches!(
        writer.append(&location(1, 10, 1, 0, "second.md")),
        Err(CorpusError::InvalidFormat {
            component: "locations.v1",
            ..
        })
    ));
}

#[test]
fn writer_allows_documents_to_be_registered_before_sentence_streaming() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let mut writer = location_writer(&path);
    writer
        .register_document_unresolved(DocumentId::new(10), 0, Arc::from("first.md"), 0, false)
        .unwrap();
    writer
        .register_document_unresolved(DocumentId::new(20), 1, Arc::from("second.md"), 1, false)
        .unwrap();

    writer.append(&location(0, 10, 0, 0, "first.md")).unwrap();
    writer.append(&location(1, 20, 1, 0, "second.md")).unwrap();
    writer.finish(analysis(1)).unwrap();

    let mapped = MappedLocations::open(&path, &analysis(1)).unwrap();
    assert_eq!(mapped.sentence(0).unwrap().source_name.as_ref(), "first.md");
    assert_eq!(
        mapped.sentence(1).unwrap().source_name.as_ref(),
        "second.md"
    );
}

#[test]
fn writer_allows_a_registered_document_to_have_zero_sentences() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let mut writer = location_writer(&path);
    writer
        .register_document_unresolved(DocumentId::new(10), 0, Arc::from("empty.md"), 0, false)
        .unwrap();
    writer
        .register_document_unresolved(DocumentId::new(20), 1, Arc::from("nonempty.md"), 1, false)
        .unwrap();

    writer
        .append(&location(0, 20, 1, 0, "nonempty.md"))
        .unwrap();
    writer.finish(analysis(1)).unwrap();

    let mapped = MappedLocations::open(&path, &analysis(1)).unwrap();
    assert_eq!(mapped.document_count(), 2);
    assert_eq!(
        mapped.sentence(0).unwrap().source_name.as_ref(),
        "nonempty.md"
    );
}

#[test]
fn mapped_open_rejects_an_unexpected_analysis_identity() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    write_fixture(&path, analysis(1));

    assert!(matches!(
        MappedLocations::open(&path, &analysis(2)),
        Err(CorpusError::AnalysisIdentityMismatch {
            component: "locations.v1",
        })
    ));
}

#[test]
fn mapped_open_rejects_a_header_count_inconsistent_with_its_sections() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let corrupt = directory.path().join("wrong-count.v1");
    write_fixture(&path, analysis(1));
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[48..56].copy_from_slice(&2_u64.to_le_bytes());
    std::fs::write(&corrupt, bytes).unwrap();

    assert!(matches!(
        MappedLocations::open(&corrupt, &analysis(1)),
        Err(CorpusError::InvalidFormat {
            component: "locations.v1",
            ..
        })
    ));
}

#[test]
fn mapped_open_rejects_a_truncated_directory() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let truncated = directory.path().join("truncated.v1");
    write_fixture(&path, analysis(1));
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&truncated, &bytes[..128]).unwrap();

    assert!(matches!(
        MappedLocations::open(&truncated, &analysis(1)),
        Err(CorpusError::Truncated { .. })
    ));
}

#[test]
fn mapped_sentence_detects_a_corrupt_payload_lazily() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let corrupt = directory.path().join("corrupt.v1");
    write_fixture(&path, analysis(1));
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[128] ^= 1;
    std::fs::write(&corrupt, bytes).unwrap();

    let mapped = MappedLocations::open(&corrupt, &analysis(1)).unwrap();
    assert!(matches!(
        mapped.sentence(0),
        Err(CorpusError::VerificationMismatch {
            component: "locations.v1",
            ..
        })
    ));
}

#[test]
fn verifying_one_block_does_not_skip_verifying_a_later_corrupt_block() {
    const RECORDS_PER_BLOCK: u64 = 1024;
    let total = RECORDS_PER_BLOCK * 2 + 5;
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let mut writer = location_writer(&path);
    for ordinal in 0..total {
        writer
            .append(&location(ordinal, 10, 0, ordinal, "first.md"))
            .unwrap();
    }
    writer.finish(analysis(1)).unwrap();

    // The record section starts at byte 128 with 24-byte records.
    let mut bytes = std::fs::read(&path).unwrap();
    let second_block_payload = 128 + usize::try_from(RECORDS_PER_BLOCK * 24).unwrap();
    bytes[second_block_payload + 40] ^= 1;
    let corrupt = directory.path().join("corrupt-second-block.v1");
    std::fs::write(&corrupt, bytes).unwrap();

    let mapped = MappedLocations::open(&corrupt, &analysis(1)).unwrap();
    for ordinal in 0..RECORDS_PER_BLOCK {
        assert_eq!(
            mapped.sentence(ordinal).unwrap().corpus_sentence_ordinal,
            ordinal
        );
    }
    let requested = RECORDS_PER_BLOCK + 700;
    assert!(matches!(
        mapped.sentence(requested),
        Err(CorpusError::VerificationMismatch {
            component: "locations.v1",
            sentence_ordinal: Some(ordinal),
            ..
        }) if ordinal == requested
    ));
    assert!(matches!(
        mapped.sentence(RECORDS_PER_BLOCK),
        Err(CorpusError::VerificationMismatch { .. })
    ));
    let last = total - 1;
    let ordinals = [last, 0, last, last - 1];
    let batch = mapped.sentences(&ordinals).unwrap();
    for (location, ordinal) in batch.iter().zip(ordinals) {
        assert_eq!(location.document_sentence_ordinal, ordinal);
    }
    assert!(mapped.sentence(total).is_err());
    assert!(matches!(
        mapped.verify_integrity(),
        Err(CorpusError::VerificationMismatch {
            sentence_ordinal: Some(RECORDS_PER_BLOCK),
            ..
        })
    ));
}

#[test]
fn verified_sentence_document_ids_must_match_their_dense_ordinals() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    write_fixture(&path, analysis(1));
    let original = std::fs::read(&path).unwrap();
    for wrong_ordinal in [1_u64, 2, u64::MAX] {
        let mut bytes = original.clone();
        let records = usize::try_from(read_u64(&bytes, 64)).unwrap();
        let blocks = usize::try_from(read_u64(&bytes, 72)).unwrap();
        bytes[records + 8..records + 16].copy_from_slice(&wrong_ordinal.to_le_bytes());
        let hash = blake3::hash(&bytes[records..blocks]);
        bytes[blocks + 24..blocks + 56].copy_from_slice(hash.as_bytes());
        rewrite_directory_checksum(&mut bytes);
        std::fs::write(&path, bytes).unwrap();

        let mapped = MappedLocations::open(&path, &analysis(1)).unwrap();
        assert_eq!(mapped.document_ordinal(0).unwrap(), wrong_ordinal);
        assert!(matches!(
            mapped.verify_integrity(),
            Err(CorpusError::InvalidFormat {
                component: "locations.v1",
                ..
            })
        ));
    }
}

#[test]
fn full_integrity_verification_detects_valid_utf8_source_name_tampering() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let corrupt = directory.path().join("corrupt-name.v1");
    write_fixture(&path, analysis(1));
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] = b'D';
    std::fs::write(&corrupt, bytes).unwrap();

    let mapped = MappedLocations::open(&corrupt, &analysis(1)).unwrap();
    assert_eq!(
        mapped.document_name(DocumentId::new(20)).unwrap(),
        "second.mD"
    );
    assert!(matches!(
        mapped.verify_integrity(),
        Err(CorpusError::VerificationMismatch {
            component: "locations.v1",
            ..
        })
    ));
}

#[test]
fn full_integrity_verification_rejects_substituted_valid_utf8_name_offset() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("locations.v1");
    let corrupt = directory.path().join("substituted-name-offset.v1");
    write_fixture(&path, analysis(1));
    let mut bytes = std::fs::read(&path).unwrap();
    let documents_offset = usize::try_from(read_u64(&bytes, 80)).unwrap();
    let strings_offset = read_u64(&bytes, 88);
    bytes[documents_offset + 16..documents_offset + 24]
        .copy_from_slice(&(strings_offset + 8).to_le_bytes());
    rewrite_directory_checksum(&mut bytes);
    std::fs::write(&corrupt, bytes).unwrap();

    let mapped = MappedLocations::open(&corrupt, &analysis(1)).unwrap();
    assert_eq!(
        mapped.document_name(DocumentId::new(10)).unwrap(),
        "second.m"
    );
    assert!(matches!(
        mapped.verify_integrity(),
        Err(CorpusError::InvalidFormat {
            component: "locations.v1",
            ..
        })
    ));
}

const RANGES: [(u64, u64, Option<usize>); 8] = [
    (0, 8, Some(8)),
    (8, 0, Some(0)),
    (3, 2, Some(2)),
    (0, 9, None),
    (9, 0, None),
    (u64::MAX, 0, None),
    (u64::MAX, 1, None),
    (1, u64::MAX, None),
];

#[test]
fn a_range_outside_the_component_names_overflow_or_the_truncated_offset() {
    let bytes = [7_u8; 8];
    for (offset, len, expected) in RANGES {
        let checked = super::ensure_range(8, offset, len);
        match (super::checked_subslice(&bytes, offset, len), expected) {
            (Ok(found), Some(expected)) => {
                assert_eq!(found.len(), expected);
                assert!(checked.is_ok());
            }
            (Err(CorpusError::InvalidFormat { component, message }), None) => {
                assert!(offset.checked_add(len).is_none(), "{offset}+{len}");
                assert_eq!(
                    (component, message.as_str()),
                    (super::COMPONENT, "offset overflow")
                );
                assert_eq!(
                    format!("{checked:?}"),
                    format!("{:?}", Err::<(), _>(super::invalid("offset overflow")))
                );
            }
            (
                Err(CorpusError::Truncated {
                    component,
                    offset: at,
                }),
                None,
            ) => {
                assert!(offset.checked_add(len).is_some(), "{offset}+{len}");
                assert_eq!((component, at), (super::COMPONENT, offset));
                assert_eq!(
                    format!("{checked:?}"),
                    format!("{:?}", Err::<(), _>(super::truncated(offset)))
                );
            }
            (found, _) => panic!("{offset}+{len}: {found:?}"),
        }
    }
}
