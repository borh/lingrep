// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::unwrap_used)]

use lingrep_core::token_match::{AttributeKey, TokenAttributeIndex};
use lingrep_corpus::{AnalysisIdentity, CorpusArtifact, CorpusError, PreparedSentenceSource};

use crate::artifact::build_two_document_artifact;

fn assert_prepared_source(_: &PreparedSentenceSource) {}

#[tokio::test]
async fn artifact_is_the_public_prepared_source_factory() {
    let directory = tempfile::tempdir().unwrap();
    let root = build_two_document_artifact(directory.path()).await;
    let artifact = CorpusArtifact::open(&root).unwrap();

    let projection = artifact
        .token_schema()
        .unwrap()
        .bind_projection([AttributeKey::from(TokenAttributeIndex::Orth)])
        .unwrap();
    let bound = artifact.bound_sentence_source(&projection).unwrap();
    assert_prepared_source(&bound);
}

#[tokio::test]
async fn written_word_fallback_checks_residency_before_loading_a_token_block() {
    let directory = tempfile::tempdir().unwrap();
    let root = build_two_document_artifact(directory.path()).await;
    let artifact = CorpusArtifact::open(&root).unwrap();
    let reader = artifact.token_reader().unwrap();
    assert_eq!(reader.sentence_words_bounded(0, 0).unwrap(), None);
    assert_eq!(reader.decoded_block_count(), 0);
    assert_eq!(
        reader.sentence_words_bounded(0, 128 * 1024).unwrap(),
        Some(vec!["token-0".into()])
    );
    assert!(reader.sentence_words_bounded(u64::MAX, usize::MAX).is_err());
}

#[tokio::test]
async fn prepared_realization_reuse_checks_the_expected_identity() {
    let directory = tempfile::tempdir().unwrap();
    let root = build_two_document_artifact(directory.path()).await;
    let artifact = CorpusArtifact::open(&root).unwrap();
    assert!(CorpusArtifact::open_expected_analysis(&root, artifact.analysis_identity()).is_ok());
    assert!(matches!(
        CorpusArtifact::open_expected_analysis(&root, &AnalysisIdentity::from_bytes([0; 32])),
        Err(CorpusError::AnalysisIdentityMismatch { .. })
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn an_open_artifact_does_not_open_readers_on_a_replacement_directory() {
    let directory = tempfile::tempdir().unwrap();
    let root = build_two_document_artifact(directory.path()).await;
    let artifact = CorpusArtifact::open(&root).unwrap();
    let reader = artifact.token_reader().unwrap();

    let moved = directory.path().join("moved");
    std::fs::rename(&root, &moved).unwrap();
    std::fs::create_dir(&root).unwrap();
    for file in std::fs::read_dir(&moved).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), root.join(file.file_name())).unwrap();
    }
    assert!(CorpusArtifact::open_expected_analysis(&root, artifact.analysis_identity()).is_ok());
    assert!(matches!(
        artifact.token_reader(),
        Err(CorpusError::ArtifactBindingMismatch { .. })
    ));
    assert!(matches!(
        artifact.provenance_view().await,
        Err(CorpusError::ArtifactBindingMismatch { .. })
    ));
    assert_eq!(
        reader.sentence_words_bounded(0, 128 * 1024).unwrap(),
        Some(vec!["token-0".into()])
    );
}
