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
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{ProvenanceView, ProvenanceWriter};
use crate::{
    AnalysisIdentity, CorpusError, DocumentId, RichSentenceMetadata, SectionCoverage, SentenceId,
    SentenceLocation,
};
use sqlx::{Connection, Row, SqliteConnection, sqlite::SqliteConnectOptions};

fn analysis_identity() -> AnalysisIdentity {
    AnalysisIdentity::from_bytes([42; 32])
}

#[tokio::test]
async fn paragraph_reading_uses_primary_key_lookups_from_bounded_membership() {
    let mut connection = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    sqlx::raw_sql(super::SCHEMA)
        .execute(&mut connection)
        .await
        .unwrap();
    let plan = sqlx::query(sqlx::AssertSqlSafe(format!(
        "EXPLAIN QUERY PLAN {}",
        super::READING_PARAGRAPHS_QUERY
    )))
    .bind(0_i64)
    .bind(257_i64)
    .fetch_all(&mut connection)
    .await
    .unwrap();
    let steps = plan
        .iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect::<Vec<_>>();
    assert!(
        steps
            .iter()
            .any(|step| step.contains("SEARCH d USING INTEGER PRIMARY KEY")),
        "{steps:?}"
    );
    assert!(
        !steps
            .iter()
            .any(|step| step.contains("division_kind") || step.contains("SCAN d")),
        "{steps:?}"
    );
}

fn location(
    sentence: u64,
    source_name: &str,
    document_ordinal: u64,
    document_sentence_ordinal: u64,
) -> SentenceLocation {
    location_for_document(
        sentence,
        DocumentId::new(11 + document_ordinal),
        source_name,
        document_ordinal,
        document_sentence_ordinal,
    )
}

fn location_for_document(
    sentence: u64,
    document_id: DocumentId,
    source_name: &str,
    document_ordinal: u64,
    document_sentence_ordinal: u64,
) -> SentenceLocation {
    SentenceLocation {
        lookaround_divisions: None,
        source_metadata: None,
        corpus_sentence_ordinal: sentence,
        document_id,
        document_ordinal,
        document_sentence_ordinal,
        source_name: Arc::from(source_name),
    }
}

fn rich() -> RichSentenceMetadata {
    RichSentenceMetadata {
        structure: Default::default(),
        region_labels: vec!["body".into()].into_boxed_slice(),
        metadata_json: Some(r#"{"genre":"paper"}"#.into()),
        sentence_metadata_json: None,
    }
}

#[derive(Clone, Copy)]
struct StorageShape {
    name: &'static str,
    documents: u64,
    sentences_per_document: u64,
}

const SMOKE: StorageShape = StorageShape {
    name: "smoke",
    documents: 10,
    sentences_per_document: 10,
};
const REPRESENTATIVE: StorageShape = StorageShape {
    name: "representative",
    documents: 155,
    sentences_per_document: 32,
};
const STRESS: StorageShape = StorageShape {
    name: "stress",
    documents: 1_024,
    sentences_per_document: 5,
};

async fn connection(path: &Path) -> SqliteConnection {
    SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false),
    )
    .await
    .unwrap()
}

async fn finished_two_sentence_view(path: &Path) -> ProvenanceView {
    let analysis = analysis_identity();
    let mut writer = ProvenanceWriter::create(path, &[]).await.unwrap();
    writer
        .push_sentence(&location(0, "first.md", 0, 0), &rich())
        .await
        .unwrap();
    writer
        .push_sentence(&location(1, "second.md", 1, 0), &rich())
        .await
        .unwrap();
    writer.finish(analysis).await.unwrap();
    ProvenanceView::open(path, &analysis_identity())
        .await
        .unwrap()
}

fn shape_rich(document: u64, _document_sentence: u64) -> RichSentenceMetadata {
    RichSentenceMetadata {
        structure: Default::default(),
        region_labels: vec![format!("region-{}", document % 8)].into_boxed_slice(),
        metadata_json: Some(format!(r#"{{"document":{document}}}"#)),
        sentence_metadata_json: None,
    }
}

async fn characterize_storage(shape: StorageShape) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(format!("{}.sqlite", shape.name));
    let total = shape.documents * shape.sentences_per_document;
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    for document in 0..shape.documents {
        let document_id = DocumentId::new(10_000 + document * 17);
        for document_sentence in 0..shape.sentences_per_document {
            let sentence = document * shape.sentences_per_document + document_sentence;
            writer
                .push_sentence(
                    &location_for_document(
                        sentence,
                        document_id,
                        &format!("document-{document}.md"),
                        document,
                        document_sentence,
                    ),
                    &shape_rich(document, document_sentence),
                )
                .await
                .unwrap();
        }
    }
    writer.finish(analysis_identity()).await.unwrap();

    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    assert_eq!(view.sentence_count(), total);
    for sentence in [0, total / 2, total - 1] {
        let document = sentence / shape.sentences_per_document;
        let document_sentence = sentence % shape.sentences_per_document;
        assert_eq!(
            view.rich_sentence(SentenceId::new(sentence)).await.unwrap(),
            shape_rich(document, document_sentence)
        );
    }
    let mut exported = 0_u64;
    for sentence in 0..total {
        let document = sentence / shape.sentences_per_document;
        let document_sentence = sentence % shape.sentences_per_document;
        assert_eq!(
            view.rich_sentence(SentenceId::new(sentence)).await.unwrap(),
            shape_rich(document, document_sentence)
        );
        exported += 1;
    }
    assert_eq!(exported, total);

    let mut database = connection(&path).await;
    let row = sqlx::query(
        "SELECT COUNT(*) AS sentence_count, COUNT(DISTINCT document_id) AS document_count FROM sentence_provenance",
    )
    .fetch_one(&mut database)
    .await
    .unwrap();
    assert_eq!(
        row.try_get::<i64, _>("sentence_count").unwrap(),
        total as i64
    );
    assert_eq!(
        row.try_get::<i64, _>("document_count").unwrap(),
        shape.documents as i64
    );
    database.close().await.unwrap();
    assert!(fs::metadata(&path).unwrap().len() > 0);
    for suffix in ["-wal", "-shm", "-journal"] {
        assert!(
            fs::symlink_metadata(PathBuf::from(format!("{}{suffix}", path.display())))
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        );
    }
}

#[tokio::test]
async fn writer_creates_no_shared_memory_index_while_building() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("building.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence(&location(0, "first.md", 0, 0), &rich())
        .await
        .unwrap();
    assert!(!PathBuf::from(format!("{}-shm", path.display())).exists());
    writer.finish(analysis_identity()).await.unwrap();
}

#[tokio::test]
async fn writer_builds_where_no_shared_memory_index_can_be_created() {
    // A directory at the `-shm` path makes SQLite's shared-memory open fail, as an
    // unmappable `-shm` file does on 9p.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("building.sqlite");
    let shared_memory = PathBuf::from(format!("{}-shm", path.display()));
    fs::create_dir(&shared_memory).unwrap();
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence(&location(0, "first.md", 0, 0), &rich())
        .await
        .unwrap();
    // `finish` rejects any sidecar path, including this fixture.
    fs::remove_dir(&shared_memory).unwrap();
    writer.finish(analysis_identity()).await.unwrap();

    ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
}

#[tokio::test]
async fn immutable_view_opens_literal_sqlite_path_and_returns_only_rich_metadata() {
    // Would fail if the reader builds a SQLite URL instead of passing the literal
    // path to SqliteConnectOptions: `?` and `#` would then alter its meaning.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("corpus ? #.sqlite");
    let analysis = analysis_identity();
    let location = location(0, "nested/a.md", 0, 0);
    let rich = RichSentenceMetadata {
        structure: Default::default(),
        region_labels: vec!["body".into()].into_boxed_slice(),
        metadata_json: Some(r#"{"genre":"paper"}"#.into()),
        sentence_metadata_json: None,
    };

    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer.push_sentence(&location, &rich).await.unwrap();
    writer.finish(analysis).await.unwrap();

    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    assert_eq!(view.rich_sentence(SentenceId::new(0)).await.unwrap(), rich);
    for suffix in ["-wal", "-shm", "-journal"] {
        assert!(!PathBuf::from(format!("{}{suffix}", path.display())).exists());
    }
}

#[tokio::test]
async fn sentence_metadata_and_declared_keys_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sentence-metadata.sqlite");
    let analysis = analysis_identity();
    let with_sent_id = RichSentenceMetadata {
        structure: Default::default(),
        sentence_metadata_json: Some(r#"{"sent_id":"train-s1"}"#.into()),
        ..rich()
    };
    let without = rich();

    let mut writer = ProvenanceWriter::create(&path, &["sent_id".to_owned()])
        .await
        .unwrap();
    writer
        .push_sentence(&location(0, "a.conllu", 0, 0), &with_sent_id)
        .await
        .unwrap();
    writer
        .push_sentence(&location(1, "a.conllu", 0, 1), &without)
        .await
        .unwrap();
    writer.finish(analysis).await.unwrap();

    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    assert_eq!(
        view.sentence_metadata_keys().await.unwrap(),
        std::collections::BTreeSet::from(["sent_id".to_owned()])
    );
    // Only the sentence that carries metadata has a row.
    assert_eq!(
        view.sentence_metadata_page(0).await.unwrap(),
        vec![(0, r#"{"sent_id":"train-s1"}"#.to_owned())]
    );
    // The rich read returns the sentence's own metadata beside the document's.
    assert_eq!(
        view.rich_sentence(SentenceId::new(0)).await.unwrap(),
        with_sent_id
    );
    assert_eq!(
        view.rich_sentence(SentenceId::new(1)).await.unwrap(),
        without
    );
}

#[tokio::test]
async fn a_reader_declaring_no_keys_records_none() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("no-keys.sqlite");
    let analysis = analysis_identity();
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence(&location(0, "a.md", 0, 0), &rich())
        .await
        .unwrap();
    writer.finish(analysis).await.unwrap();

    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    assert!(view.sentence_metadata_keys().await.unwrap().is_empty());
    assert!(view.sentence_metadata_page(0).await.unwrap().is_empty());
}

#[tokio::test]
async fn immutable_view_rejects_a_different_analysis_identity() {
    // Would fail if a reader could reuse rich metadata from a different analysis.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let location = location(0, "source.md", 0, 0);
    let rich = RichSentenceMetadata {
        structure: Default::default(),
        region_labels: Box::new([]),
        metadata_json: None,
        sentence_metadata_json: None,
    };

    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer.push_sentence(&location, &rich).await.unwrap();
    writer.finish(analysis_identity()).await.unwrap();

    let error = match ProvenanceView::open(&path, &AnalysisIdentity::from_bytes([99; 32])).await {
        Ok(_) => panic!("mismatched analysis identity must not open"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "analysis_identity_mismatch");
}

#[tokio::test]
async fn immutable_view_exposes_the_committed_contiguous_sentence_count() {
    // Would fail if the writer did not track accepted sentence ordinals and
    // commit their total with the ready state.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");

    let view = finished_two_sentence_view(&path).await;

    assert_eq!(view.sentence_count(), 2);
    assert_eq!(
        view.rich_sentence(SentenceId::new(0)).await.unwrap(),
        rich()
    );
    assert_eq!(
        view.rich_sentence(SentenceId::new(1)).await.unwrap(),
        rich()
    );
}

#[tokio::test]
async fn immutable_view_rejects_malformed_identity_distinctly_from_a_mismatch() {
    // Would fail if corrupt identity bytes were silently treated as a different
    // but well-formed analysis identity.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let _view = finished_two_sentence_view(&path).await;
    let mut database = connection(&path).await;
    sqlx::query("UPDATE provenance_identity SET analysis_identity=x'00'")
        .execute(&mut database)
        .await
        .unwrap();
    database.close().await.unwrap();

    assert!(matches!(
        ProvenanceView::open(&path, &analysis_identity()).await,
        Err(CorpusError::InvalidFormat {
            component: "provenance.sqlite",
            ..
        })
    ));
}

#[tokio::test]
async fn immutable_view_rejects_wrong_schema_before_identity_comparison() {
    // Would fail if an unsupported format could masquerade as an identity miss.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let _view = finished_two_sentence_view(&path).await;
    let mut database = connection(&path).await;
    sqlx::query("UPDATE provenance_identity SET schema_version=99")
        .execute(&mut database)
        .await
        .unwrap();
    database.close().await.unwrap();

    assert!(matches!(
        ProvenanceView::open(&path, &analysis_identity()).await,
        Err(CorpusError::UnsupportedSchema {
            component: "provenance.sqlite",
            version: 99,
        })
    ));
}

#[tokio::test]
async fn immutable_view_rejects_unready_or_count_inconsistent_storage() {
    // Would fail if the reader used a building database or trusted its count
    // without checking the persisted contiguous row relation.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let _view = finished_two_sentence_view(&path).await;
    let mut database = connection(&path).await;
    sqlx::query("UPDATE provenance_identity SET state='building'")
        .execute(&mut database)
        .await
        .unwrap();
    database.close().await.unwrap();
    assert!(matches!(
        ProvenanceView::open(&path, &analysis_identity()).await,
        Err(CorpusError::VerificationMismatch { .. })
    ));

    let mut database = connection(&path).await;
    sqlx::query("UPDATE provenance_identity SET state='ready', sentence_count=3")
        .execute(&mut database)
        .await
        .unwrap();
    database.close().await.unwrap();
    assert!(matches!(
        ProvenanceView::open(&path, &analysis_identity()).await,
        Err(CorpusError::SentenceCountMismatch {
            component: "provenance.sqlite",
        })
    ));
}

#[tokio::test]
async fn immutable_view_rejects_noncontiguous_sentence_ids() {
    // Would fail if a hole in the row relation could make metadata attach to a
    // different dense `locations.v1` sentence.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let _view = finished_two_sentence_view(&path).await;
    let mut database = connection(&path).await;
    sqlx::query("UPDATE sentence_provenance SET sentence_id=2 WHERE sentence_id=1")
        .execute(&mut database)
        .await
        .unwrap();
    database.close().await.unwrap();

    assert!(matches!(
        ProvenanceView::open(&path, &analysis_identity()).await,
        Err(CorpusError::SentenceCountMismatch {
            component: "provenance.sqlite",
        })
    ));
}

#[tokio::test]
async fn immutable_view_rejects_regular_and_dangling_sqlite_sidecars() {
    // Would fail if `exists` rather than lstat semantics allowed a dangling
    // journal-link, or if immutable open happened before directory validation.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let _view = finished_two_sentence_view(&path).await;
    let wal = PathBuf::from(format!("{}-wal", path.display()));
    fs::write(&wal, b"unexpected").unwrap();
    assert!(matches!(
        ProvenanceView::open(&path, &analysis_identity()).await,
        Err(CorpusError::SqliteSidecar)
    ));
    fs::remove_file(&wal).unwrap();

    #[cfg(unix)]
    {
        let journal = PathBuf::from(format!("{}-journal", path.display()));
        std::os::unix::fs::symlink("missing-target", &journal).unwrap();
        assert!(matches!(
            ProvenanceView::open(&path, &analysis_identity()).await,
            Err(CorpusError::SqliteSidecar)
        ));
    }
}

#[tokio::test]
async fn writer_refuses_an_existing_database_without_changing_bytes_or_sidecars() {
    // Would fail if SQLite opened the final path before this API claimed it.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("existing.sqlite");
    let original = b"do not replace this artifact";
    fs::write(&path, original).unwrap();
    let sidecars = [
        ("-wal", b"original wal bytes".as_slice()),
        ("-shm", b"original shm bytes".as_slice()),
        ("-journal", b"original journal bytes".as_slice()),
    ];
    for (suffix, bytes) in sidecars {
        fs::write(PathBuf::from(format!("{}{suffix}", path.display())), bytes).unwrap();
    }

    assert!(matches!(
        ProvenanceWriter::create(&path, &[]).await,
        Err(CorpusError::DestinationExists { path: ref found }) if found == &path
    ));
    assert_eq!(fs::read(&path).unwrap(), original);
    for (suffix, bytes) in sidecars {
        let sidecar = PathBuf::from(format!("{}{suffix}", path.display()));
        assert_eq!(fs::read(&sidecar).unwrap(), bytes);
        assert!(fs::symlink_metadata(sidecar).unwrap().file_type().is_file());
    }
}

#[tokio::test]
async fn writer_rejects_sidecars_left_after_close() {
    // Would fail if `finish` claimed a single-file artifact despite a companion
    // directory entry surviving SQLite's DELETE-journal transition.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence(&location(0, "source.md", 0, 0), &rich())
        .await
        .unwrap();
    fs::create_dir(PathBuf::from(format!("{}-journal", path.display()))).unwrap();

    let error = writer.finish(analysis_identity()).await.unwrap_err();
    assert_eq!(error.code(), "io", "{error}");
    assert!(
        error.to_string().contains(&path.display().to_string()),
        "{error}"
    );
}

#[tokio::test]
async fn writer_rejects_a_noncontiguous_sentence_before_it_can_be_committed() {
    // Would fail if a writer accepted a gap that a later immutable view could
    // not safely compose with dense locations.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();

    assert!(matches!(
        writer
            .push_sentence(&location(1, "source.md", 0, 1), &rich())
            .await,
        Err(CorpusError::InvalidFormat {
            component: "provenance.sqlite",
            ..
        })
    ));
    writer
        .push_sentence(&location(0, "source.md", 0, 0), &rich())
        .await
        .unwrap();
    writer.finish(analysis_identity()).await.unwrap();
}

#[tokio::test]
async fn rich_metadata_keeps_multi_document_attribution_and_hostile_text_bound_to_sentence() {
    // Would fail if a multi-row query attributed rich text by result position or
    // interpolated untrusted metadata instead of binding it as data.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let hostile = RichSentenceMetadata {
        structure: Default::default(),
        region_labels: vec!["body".into()].into_boxed_slice(),
        metadata_json: Some(r#"{"note":"<script>alert(1)</script>' OR 1=1 --"}"#.into()),
        sentence_metadata_json: None,
    };
    let second = rich();
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence(&location(0, "first.md", 0, 0), &hostile)
        .await
        .unwrap();
    writer
        .push_sentence(&location(1, "second.md", 1, 0), &second)
        .await
        .unwrap();
    writer.finish(analysis_identity()).await.unwrap();

    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    assert_eq!(view.sentence_count(), 2);
    assert_eq!(
        view.rich_sentence(SentenceId::new(1)).await.unwrap(),
        second
    );
    assert_eq!(
        view.rich_sentence(SentenceId::new(0)).await.unwrap(),
        hostile
    );
}

#[tokio::test]
async fn finished_storage_is_versioned_ready_counted_and_single_file() {
    // Would fail if finalization did not atomically record the ready/count
    // metadata that immutable open validates, or leaked SQLite companions.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let _view = finished_two_sentence_view(&path).await;
    let mut database = connection(&path).await;
    let row = sqlx::query(
        "SELECT schema_version, state, sentence_count FROM provenance_identity WHERE singleton=1",
    )
    .fetch_one(&mut database)
    .await
    .unwrap();
    assert_eq!(
        row.try_get::<i64, _>("schema_version").unwrap(),
        i64::from(super::SCHEMA_VERSION)
    );
    assert_eq!(row.try_get::<String, _>("state").unwrap(), "ready");
    assert_eq!(row.try_get::<i64, _>("sentence_count").unwrap(), 2);
    database.close().await.unwrap();
    for suffix in ["-wal", "-shm", "-journal"] {
        assert!(
            fs::symlink_metadata(PathBuf::from(format!("{}{suffix}", path.display())))
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        );
    }
}

#[tokio::test]
async fn provenance_storage_shapes_preserve_counts_and_samples() {
    for shape in [SMOKE, REPRESENTATIVE, STRESS] {
        characterize_storage(shape).await;
    }
}

#[tokio::test]
async fn private_rows_keep_distinct_document_ids_and_their_metadata_attribution() {
    // Would fail if the writer mixed locations or rich metadata between two
    // documents. The internal query proves the derived rows; no location field
    // is added to ProvenanceView's public surface.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("multi-document.sqlite");
    let first_id = DocumentId::new(41);
    let second_id = DocumentId::new(9_007);
    let first = RichSentenceMetadata {
        structure: Default::default(),
        region_labels: vec!["intro".into()].into_boxed_slice(),
        metadata_json: Some(r#"{"owner":"first"}"#.into()),
        sentence_metadata_json: None,
    };
    let second = RichSentenceMetadata {
        structure: Default::default(),
        region_labels: vec!["appendix".into()].into_boxed_slice(),
        metadata_json: Some(r#"{"owner":"second"}"#.into()),
        sentence_metadata_json: None,
    };
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence(
            &location_for_document(0, first_id, "first.md", 0, 0),
            &first,
        )
        .await
        .unwrap();
    writer
        .push_sentence(
            &location_for_document(1, second_id, "second.md", 1, 0),
            &second,
        )
        .await
        .unwrap();
    writer.finish(analysis_identity()).await.unwrap();

    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    assert_eq!(view.sentence_count(), 2);
    assert_eq!(view.rich_sentence(SentenceId::new(0)).await.unwrap(), first);
    assert_eq!(
        view.rich_sentence(SentenceId::new(1)).await.unwrap(),
        second
    );

    let mut database = connection(&path).await;
    let rows = sqlx::query(
        "SELECT sentence_id, document_id, dm.metadata_json FROM sentence_provenance sp JOIN document_metadata dm USING(document_id) ORDER BY sentence_id",
    )
    .fetch_all(&mut database)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].try_get::<i64, _>("document_id").unwrap(), 41);
    assert_eq!(
        rows[0].try_get::<String, _>("metadata_json").unwrap(),
        r#"{"owner":"first"}"#
    );
    assert_eq!(rows[1].try_get::<i64, _>("document_id").unwrap(), 9_007);
    assert_eq!(
        rows[1].try_get::<String, _>("metadata_json").unwrap(),
        r#"{"owner":"second"}"#
    );
    database.close().await.unwrap();
}

async fn coverage_view(path: &Path) -> ProvenanceView {
    let mut writer = ProvenanceWriter::create(path, &[]).await.unwrap();
    for (sentence, region) in [(0, "b,m,a"), (1, "b,m,n"), (2, "b,n")] {
        let mut metadata = rich();
        metadata.region_labels = region
            .split(',')
            .map(str::to_owned)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        writer
            .push_sentence(&location(sentence, "paper.md", 0, sentence), &metadata)
            .await
            .unwrap();
    }
    writer.finish(analysis_identity()).await.unwrap();
    ProvenanceView::open(path, &analysis_identity())
        .await
        .unwrap()
}

#[tokio::test]
async fn section_coverage_uses_spans_and_orders_coverage_then_label() {
    let directory = tempfile::tempdir().unwrap();
    let view = coverage_view(&directory.path().join("coverage.sqlite")).await;

    assert_eq!(
        view.section_coverage(4).await.unwrap(),
        [
            SectionCoverage {
                label: "b".into(),
                coverage: 3,
            },
            SectionCoverage {
                label: "m".into(),
                coverage: 2,
            },
            SectionCoverage {
                label: "n".into(),
                coverage: 2,
            },
            SectionCoverage {
                label: "a".into(),
                coverage: 1,
            },
        ]
    );
}

#[tokio::test]
async fn section_coverage_enforces_the_explicit_label_capacity() {
    let directory = tempfile::tempdir().unwrap();
    let view = coverage_view(&directory.path().join("coverage.sqlite")).await;

    assert_eq!(
        view.section_coverage(3).await.unwrap_err().code(),
        "section_label_capacity"
    );
    assert_eq!(
        view.section_coverage(0).await.unwrap_err().code(),
        "section_label_capacity"
    );
}

#[tokio::test]
async fn section_coverage_is_empty_when_the_artifact_has_no_regions() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("empty-regions.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    let mut metadata = rich();
    metadata.region_labels = Box::new([]);
    writer
        .push_sentence(&location(0, "paper.md", 0, 0), &metadata)
        .await
        .unwrap();
    writer.finish(analysis_identity()).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();

    assert!(view.section_coverage(8).await.unwrap().is_empty());
}

#[tokio::test]
async fn document_metadata_returns_one_row_per_document_with_its_sentence_span() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let analysis = analysis_identity();
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    // Two documents, three sentences then two, with frontmatter on the first
    // sentence of each — the shape the writer produces, since metadata is
    // duplicated across a document's rows.
    for sentence in 0..3 {
        writer
            .push_sentence(
                &location_for_document(sentence, DocumentId::new(0), "a.md", 0, sentence),
                &rich(),
            )
            .await
            .unwrap();
    }
    for sentence in 0..2 {
        writer
            .push_sentence(
                &location_for_document(3 + sentence, DocumentId::new(1), "b.md", 1, sentence),
                &rich(),
            )
            .await
            .unwrap();
    }
    writer.finish(analysis).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();

    let rows = view.document_metadata_page(0).await.unwrap();

    assert_eq!(rows.len(), 2, "one row per document, not per sentence");
    assert_eq!(rows[0].document_id, DocumentId::new(0));
    assert_eq!(rows[0].first_sentence, 0);
    assert_eq!(rows[0].sentence_count, 3);
    assert_eq!(rows[1].document_id, DocumentId::new(1));
    assert_eq!(rows[1].first_sentence, 3);
    assert_eq!(rows[1].sentence_count, 2);
    assert_eq!(
        rows.iter().map(|row| row.sentence_count).sum::<u64>(),
        view.sentence_count(),
        "the spans tile the artifact"
    );
    assert_eq!(
        rows[0].metadata_json.as_deref(),
        Some(r#"{"genre":"paper"}"#),
        "frontmatter is returned as stored text, not as parsed metadata"
    );
}

#[tokio::test]
async fn document_metadata_returns_none_for_a_document_without_frontmatter() {
    // The writer emits NULL for an empty `Metadata`, so this is a state the
    // artifact produces legitimately — data, not corruption.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let analysis = analysis_identity();
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence(
            &location_for_document(0, DocumentId::new(0), "a.md", 0, 0),
            &RichSentenceMetadata {
                structure: Default::default(),
                region_labels: Box::new([]),
                metadata_json: None,
                sentence_metadata_json: None,
            },
        )
        .await
        .unwrap();
    writer.finish(analysis).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();

    let rows = view.document_metadata_page(0).await.unwrap();

    assert_eq!(rows.len(), 1);
    assert!(rows[0].metadata_json.is_none());
}

/// An analyzed sentence followed by two that no analysis claims: all three
/// reach storage, and only the analyzed one carries analyzer columns.
///
/// The writer holds each row until that sentence's fate is known, so this pins
/// both exits from the hold — the analysis completing the row, and the next
/// sentence forcing the one before it out as provisional. The *second*
/// unclaimed sentence is what makes this a test rather than a restatement:
/// with only one, `finish` would flush it whether or not the arrival of a new
/// sentence also flushes, and a lost row would go unnoticed.
#[tokio::test]
async fn an_analyzed_and_two_unanalyzed_sentences_all_reach_storage() {
    let tagged = |label: &str| RichSentenceMetadata {
        sentence_metadata_json: Some(serde_json::json!({"label":label}).to_string()),
        ..rich()
    };

    use lingrep_core::analysis::{
        AnalyzerPlan, AnalyzerSession, InputUnitId, NormalizationPolicy, TextUnit,
    };

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let plan = lingrep_core::analysis::VibratoPlan::configured(
        lingrep_core::testing::test_tokenizer().clone(),
        std::path::Path::new(&lingrep_core::testing::dictionary_path()),
        [0; 32],
        lingrep_core::analysis::ExtractionProfile::Morphology,
        lingrep_core::analysis::SegmentationMode::Input,
        NormalizationPolicy::Nfc,
    )
    .expect("the test dictionary lexicon enumerates");
    let projection = plan
        .schema()
        .bind_projection(plan.schema().keys().iter().cloned())
        .unwrap();
    let mut session = plan.create_session();

    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence_with_text(&location(0, "paper.md", 0, 0), &tagged("first"), "研究")
        .await
        .unwrap();
    let analyzed = session
        .analyze_bounded_batch(
            vec![
                TextUnit::sentence(InputUnitId::new(0), "研究", NormalizationPolicy::Nfc).unwrap(),
            ],
            &projection,
        )
        .unwrap()
        .into_inputs()
        .into_vec()
        .pop()
        .unwrap();
    writer.attach_analyzed_sentence(0, &analyzed).await.unwrap();
    writer
        .push_sentence_with_text(&location(1, "paper.md", 0, 1), &tagged("second"), "調査")
        .await
        .unwrap();
    writer
        .push_sentence_with_text(&location(2, "paper.md", 0, 2), &tagged("third"), "分析")
        .await
        .unwrap();
    writer.finish(analysis_identity()).await.unwrap();

    let mut connection = connection(&path).await;
    let rows = sqlx::query(
        "SELECT sp.sentence_id, json_extract(sm.metadata_json,'$.label') AS label, input_unit_id, o.normalization, analyzer_sentence_ordinal FROM sentence_provenance sp LEFT JOIN sentence_metadata sm ON sm.sentence_id=sp.sentence_id LEFT JOIN input_origins o ON o.origin_id=sp.input_origin_id ORDER BY sp.sentence_id",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();

    assert_eq!(rows.len(), 3, "every sentence is stored");
    assert_eq!(rows[0].get::<i64, _>("sentence_id"), 0);
    assert_eq!(rows[0].get::<String, _>("label"), "first");
    assert_eq!(rows[0].get::<Option<i64>, _>("input_unit_id"), Some(0));
    assert_eq!(
        rows[0].get::<Option<String>, _>("normalization").as_deref(),
        Some("nfc")
    );
    assert_eq!(
        rows[0].get::<Option<i64>, _>("analyzer_sentence_ordinal"),
        Some(0)
    );
    assert_eq!(rows[1].get::<i64, _>("sentence_id"), 1);
    assert_eq!(rows[1].get::<String, _>("label"), "second");
    assert_eq!(
        rows[1].get::<Option<i64>, _>("input_unit_id"),
        None,
        "a sentence no analysis claimed carries no analyzer columns"
    );
    assert_eq!(rows[1].get::<Option<String>, _>("normalization"), None);
    assert_eq!(
        rows[1].get::<Option<i64>, _>("analyzer_sentence_ordinal"),
        None
    );
    assert_eq!(rows[2].get::<i64, _>("sentence_id"), 2);
    assert_eq!(rows[2].get::<String, _>("label"), "third");
    assert_eq!(rows[2].get::<Option<i64>, _>("input_unit_id"), None);
    connection.close().await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    assert_eq!(
        view.sentence_analysis(SentenceId::new(0))
            .await
            .unwrap()
            .text,
        analyzed.input().text()
    );
}

#[tokio::test]
async fn immutable_view_rejects_obsolete_schema_and_invalid_document_ranges() {
    for mutation in [
        "UPDATE provenance_identity SET schema_version=1",
        "UPDATE provenance_identity SET schema_version=2",
        "UPDATE provenance_identity SET schema_version=3",
        "DELETE FROM document_metadata WHERE first_sentence=0",
        "UPDATE document_metadata SET sentence_count=2 WHERE first_sentence=0",
        "UPDATE document_metadata SET sentence_count=2 WHERE first_sentence=1",
        "INSERT INTO document_metadata VALUES(999, 2, 1, NULL)",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("provenance.sqlite");
        let view = finished_two_sentence_view(&path).await;
        drop(view);
        let mut database = connection(&path).await;
        sqlx::query(mutation).execute(&mut database).await.unwrap();
        database.close().await.unwrap();
        assert!(
            ProvenanceView::open(&path, &analysis_identity())
                .await
                .is_err(),
            "{mutation}"
        );
    }
}

#[tokio::test]
async fn document_metadata_is_stored_once_and_cannot_change_within_a_document() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    for ordinal in 0..3 {
        writer
            .push_sentence(&location(ordinal, "paper.md", 0, ordinal), &rich())
            .await
            .unwrap();
    }
    writer.finish(analysis_identity()).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    let rows = view.document_metadata_page(0).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].first_sentence, rows[0].sentence_count), (0, 3));
    for ordinal in 0..3 {
        assert_eq!(
            view.rich_sentence(SentenceId::new(ordinal))
                .await
                .unwrap()
                .metadata_json,
            rows[0].metadata_json
        );
    }
    let path = directory.path().join("changed.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence(&location(0, "paper.md", 0, 0), &rich())
        .await
        .unwrap();
    let mut changed = rich();
    changed.metadata_json = None;
    assert!(
        writer
            .push_sentence(&location(1, "paper.md", 0, 1), &changed)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn structural_corruption_cannot_be_interpreted_as_absence() {
    for mutation in [
        "UPDATE sentence_provenance SET division_ids_json='[]' WHERE sentence_id=0",
        "UPDATE sentence_provenance SET division_ids_json='[0,0]' WHERE sentence_id=0",
        "UPDATE sentence_provenance SET division_ids_json='[99]' WHERE sentence_id=0",
        "UPDATE divisions SET end_sentence=2 WHERE division_id=0",
        "UPDATE divisions SET document_id=12 WHERE division_id=0",
        "UPDATE divisions SET source_id='' WHERE division_id=0",
        "UPDATE divisions SET parent_id=99 WHERE division_id=0",
        "UPDATE divisions SET kind='bad kind' WHERE division_id=0",
        "UPDATE divisions SET metadata_json='[]' WHERE division_id=0",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("provenance.sqlite");
        drop(finished_two_sentence_view(&path).await);
        let mut database = connection(&path).await;
        sqlx::query("INSERT INTO divisions VALUES(0,11,'section','authored',NULL,0,1,'{\"role\":\"methods\"}')").execute(&mut database).await.unwrap();
        sqlx::query(
            "INSERT INTO division_observations VALUES(11,'section','{\"state\":\"observed\"}')",
        )
        .execute(&mut database)
        .await
        .unwrap();
        sqlx::query("UPDATE sentence_provenance SET division_ids_json='[0]' WHERE sentence_id=0")
            .execute(&mut database)
            .await
            .unwrap();
        database.close().await.unwrap();
        drop(
            ProvenanceView::open(&path, &analysis_identity())
                .await
                .unwrap(),
        );
        let mut database = connection(&path).await;
        sqlx::query("PRAGMA foreign_keys=OFF")
            .execute(&mut database)
            .await
            .unwrap();
        sqlx::query(mutation).execute(&mut database).await.unwrap();
        database.close().await.unwrap();
        assert!(
            ProvenanceView::open(&path, &analysis_identity())
                .await
                .is_err(),
            "{mutation}"
        );
    }
}

#[tokio::test]
async fn document_metadata_cursor_visits_each_document_across_a_full_page() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    let metadata = |document| match document {
        0 => None,
        255 => Some(serde_json::json!({"tag": "猫".repeat(6000)}).to_string()),
        _ => Some(serde_json::json!({"tag":[document,"quoted \" / 猫\n"]}).to_string()),
    };
    for ordinal in 0..520 {
        writer
            .push_sentence(
                &location(ordinal, "documents.jsonl", ordinal / 2, ordinal % 2),
                &RichSentenceMetadata {
                    metadata_json: metadata(ordinal / 2),
                    ..rich()
                },
            )
            .await
            .unwrap();
    }
    writer.finish(analysis_identity()).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    let mut pages = view.document_metadata_pages();

    for expected in [0..256, 256..260] {
        let page = pages.next_page().await.unwrap().unwrap();
        assert_eq!(
            page.iter()
                .map(|row| row.metadata_json.clone())
                .collect::<Vec<_>>(),
            expected.clone().map(metadata).collect::<Vec<_>>()
        );
        assert_eq!(
            page.iter()
                .map(|row| (
                    row.document_id.get(),
                    row.first_sentence,
                    row.sentence_count
                ))
                .collect::<Vec<_>>(),
            expected
                .map(|ordinal| (ordinal + 11, ordinal * 2, 2))
                .collect::<Vec<_>>()
        );
    }
    assert!(pages.next_page().await.unwrap().is_none());
    assert!(pages.next_page().await.unwrap().is_none());
    drop(view);

    let gap = path.with_file_name("gap.sqlite");
    std::fs::copy(&path, &gap).unwrap();
    let mut database = connection(&gap).await;
    sqlx::query("DELETE FROM sentence_provenance WHERE sentence_id=511")
        .execute(&mut database)
        .await
        .unwrap();
    database.close().await.unwrap();
    assert!(matches!(
        ProvenanceView::open(&gap, &analysis_identity()).await,
        Err(CorpusError::SentenceCountMismatch { .. })
    ));

    let mut database = connection(&path).await;
    sqlx::query("UPDATE document_metadata SET sentence_count=4 WHERE first_sentence=510")
        .execute(&mut database)
        .await
        .unwrap();
    database.close().await.unwrap();
    assert!(matches!(
        ProvenanceView::open(&path, &analysis_identity()).await,
        Err(CorpusError::VerificationMismatch { message, .. })
            if message == "document metadata ranges are not contiguous"
    ));
}

#[tokio::test]
async fn metadata_pages_bound_bytes_as_well_as_row_counts() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let metadata = (0..10)
        .map(|key| {
            (
                format!("field-{key}"),
                serde_json::Value::String("x".repeat(60000)),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let json = serde_json::Value::Object(metadata).to_string();
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    for sentence in 0..10 {
        writer
            .push_sentence(
                &location(sentence, "large.jsonl", sentence, 0),
                &RichSentenceMetadata {
                    metadata_json: Some(json.clone()),
                    sentence_metadata_json: Some(json.clone()),
                    ..rich()
                },
            )
            .await
            .unwrap();
    }
    writer.finish(analysis_identity()).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    let mut document_pages = view.document_metadata_pages();
    let documents = document_pages.next_page().await.unwrap().unwrap();
    assert_eq!(documents.len(), 6);
    assert!(
        documents
            .iter()
            .map(|row| row.metadata_json.as_ref().unwrap().len())
            .sum::<usize>()
            <= 4 * 1024 * 1024
    );
    let remaining = document_pages.next_page().await.unwrap().unwrap();
    assert_eq!(
        remaining
            .iter()
            .map(|row| row.first_sentence)
            .collect::<Vec<_>>(),
        [6, 7, 8, 9]
    );
    assert!(document_pages.next_page().await.unwrap().is_none());
    assert_eq!(view.sentence_metadata_page(0).await.unwrap().len(), 6);
    assert_eq!(view.scope_metadata_page(0, false).await.unwrap().len(), 6);
    let error = view
        .rich_sentence_page(&vec![SentenceId::new(0); 100])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("byte budget"), "{error}");
}

#[tokio::test]
async fn derived_labels_participate_in_recorded_row_byte_bounds() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("labels.sqlite");
    let labels = (0..512)
        .map(|index| format!("label-{index}-{}", "x".repeat(1024)))
        .collect::<Box<[_]>>();
    let metadata = RichSentenceMetadata {
        region_labels: labels,
        ..rich()
    };
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    for ordinal in 0..8 {
        writer
            .push_sentence(&location(ordinal, "labels.md", 0, ordinal), &metadata)
            .await
            .unwrap();
        let retained = writer
            .batch
            .iter()
            .map(|row| row.region_labels_json.len())
            .sum::<usize>();
        assert!(retained < 1024 * 1024, "retained label bytes: {retained}");
    }
    writer.finish(analysis_identity()).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    let page = view
        .rich_sentence_page(&[SentenceId::new(0)])
        .await
        .unwrap();
    assert_eq!(page[0].as_ref().unwrap().active_regions.len(), 512);
    assert!(
        view.rich_sentence_page(&vec![SentenceId::new(0); 100])
            .await
            .unwrap_err()
            .to_string()
            .contains("byte budget")
    );
}

#[tokio::test]
async fn span_stream_releases_the_connection_before_the_consumer_reads_sentence_scope() {
    use futures::StreamExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("interleaved-spans.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    for ordinal in 0..257 {
        let mut metadata = rich();
        metadata.region_labels = vec![format!("section-{}", ordinal % 2)].into_boxed_slice();
        writer
            .push_sentence(&location(ordinal, "paper.md", 0, ordinal), &metadata)
            .await
            .unwrap();
    }
    writer.finish(analysis_identity()).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    let mut spans = view.region_spans_in_span_order();
    assert_eq!(spans.next().await.unwrap().unwrap().first_sentence, 0);
    let selected = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        view.region_spans_for(&std::collections::BTreeSet::from(["section-1"])),
    )
    .await
    .expect("a paused span consumer must release the connection for scope reads")
    .unwrap();
    assert_eq!(selected.len(), 128);
    for ordinal in 1..257 {
        let span = spans.next().await.unwrap().unwrap();
        assert_eq!(span.first_sentence, ordinal);
        assert_eq!(span.end_sentence, ordinal + 1);
        assert_eq!(span.label, format!("section-{}", ordinal % 2));
    }
    assert!(spans.next().await.is_none());
}

#[tokio::test]
async fn a_corrupt_stored_analysis_is_rejected_when_read_and_by_verification() {
    type Mutation = fn(Vec<u8>) -> Vec<u8>;
    let flip_magic: Mutation = |mut blob| {
        blob[0] ^= 1;
        blob
    };
    let truncate: Mutation = |mut blob| {
        blob.pop();
        blob
    };
    let unchanged: Mutation = |blob| blob;
    for (name, block_mutation, row_mutation, first_readable) in [
        ("flipped magic byte", flip_magic, "", false),
        ("truncated payload", truncate, "", false),
        (
            "partial input identity",
            unchanged,
            "UPDATE sentence_provenance SET source_start=CASE WHEN source_start IS NULL THEN 0 END WHERE sentence_id=1",
            true,
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("provenance.sqlite");
        drop(finished_two_sentence_view(&path).await);
        let mut database = connection(&path).await;
        let block: Vec<u8> =
            sqlx::query_scalar("SELECT block FROM sentence_text WHERE first_sentence=0")
                .fetch_one(&mut database)
                .await
                .unwrap();
        sqlx::query("UPDATE sentence_text SET block=? WHERE first_sentence=0")
            .bind(block_mutation(block))
            .execute(&mut database)
            .await
            .unwrap();
        sqlx::raw_sql(row_mutation)
            .execute(&mut database)
            .await
            .unwrap();
        database.close().await.unwrap();

        let view = ProvenanceView::open(&path, &analysis_identity())
            .await
            .unwrap();
        assert_eq!(
            view.sentence_analysis(SentenceId::new(0)).await.is_ok(),
            first_readable,
            "{name}: the other sentence"
        );
        assert!(
            matches!(
                view.sentence_analysis(SentenceId::new(1)).await,
                Err(CorpusError::InvalidFormat { .. })
            ),
            "{name}: reading the corrupt row"
        );
        assert!(
            matches!(
                view.validate_stored_analyses().await,
                Err(CorpusError::InvalidFormat { .. })
            ),
            "{name}: verification"
        );
    }
}

async fn division_sweep_fixture(path: &Path) {
    let mut writer = ProvenanceWriter::create(path, &[]).await.unwrap();
    for (sentence, (document, ordinal)) in (0..6)
        .map(|ordinal| (0, ordinal))
        .chain((0..6).map(|ordinal| (1, ordinal)))
        .chain((0..4).map(|ordinal| (2, ordinal)))
        .enumerate()
    {
        writer
            .push_sentence(
                &location(
                    sentence as u64,
                    &format!("{document}.md"),
                    document,
                    ordinal,
                ),
                &rich(),
            )
            .await
            .unwrap();
    }
    writer.finish(analysis_identity()).await.unwrap();
    let mut database = connection(path).await;
    for statement in [
        "INSERT INTO divisions VALUES(0,11,'section','s',NULL,0,6,'{}')",
        "INSERT INTO divisions VALUES(1,11,'paragraph','p',0,1,4,'{}')",
        "INSERT INTO divisions VALUES(2,11,'paragraph','e',0,4,4,'{}')",
        "INSERT INTO divisions VALUES(3,12,'section','t',NULL,8,11,'{}')",
        "INSERT INTO division_observations VALUES(11,'section','{\"state\":\"observed\"}')",
        "INSERT INTO division_observations VALUES(11,'paragraph','{\"state\":\"observed\"}')",
        "INSERT INTO division_observations VALUES(12,'section','{\"state\":\"observed\"}')",
        "UPDATE sentence_provenance SET division_ids_json='[0]' WHERE sentence_id IN (0,4,5)",
        "UPDATE sentence_provenance SET division_ids_json='[0,1]' WHERE sentence_id BETWEEN 1 AND 3",
        "UPDATE sentence_provenance SET division_ids_json='[3]' WHERE sentence_id BETWEEN 8 AND 10",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut database)
            .await
            .unwrap();
    }
    database.close().await.unwrap();
}

#[tokio::test]
async fn open_reports_each_division_sweep_defect_at_any_sentence() {
    const DISAGREE: &str = "InvalidFormat { component: \"provenance.sqlite\", message: \"sentence division references disagree with authoritative extents\" }";
    const OUTSIDE: &str = "VerificationMismatch { component: \"provenance.sqlite\", sentence_ordinal: None, message: \"sentence is outside its document metadata range\" }";
    let oversized = format!("[{}0]", "0,".repeat(3100));
    for (mutation, expected) in [
        ("SELECT ?1", Ok(16)),
        (
            "UPDATE divisions SET parent_id=1 WHERE division_id=2",
            Ok(16),
        ),
        (
            "UPDATE sentence_provenance SET division_ids_json='[0]' WHERE sentence_id=2",
            Err(DISAGREE),
        ),
        (
            "UPDATE sentence_provenance SET division_ids_json='[1,0]' WHERE sentence_id=3",
            Err(DISAGREE),
        ),
        (
            "UPDATE sentence_provenance SET division_ids_json='[0,1]' WHERE sentence_id IN (4,5)",
            Err(DISAGREE),
        ),
        (
            "UPDATE sentence_provenance SET division_ids_json='[]' WHERE sentence_id BETWEEN 8 AND 10",
            Err(DISAGREE),
        ),
        (
            "UPDATE sentence_provenance SET division_ids_json='[3]' WHERE sentence_id=11",
            Err(DISAGREE),
        ),
        (
            "UPDATE sentence_provenance SET division_ids_json='x' WHERE sentence_id=2",
            Err(
                "InvalidFormat { component: \"provenance.sqlite\", message: \"expected value at line 1 column 1\" }",
            ),
        ),
        (
            "UPDATE sentence_provenance SET division_ids_json=?1 WHERE sentence_id BETWEEN 12 AND 13",
            Err(
                "InvalidFormat { component: \"provenance.sqlite\", message: \"division reference list exceeds its byte budget\" }",
            ),
        ),
        (
            "UPDATE divisions SET end_sentence=5 WHERE division_id=1",
            Err(DISAGREE),
        ),
        (
            "UPDATE divisions SET end_sentence=3 WHERE division_id=1",
            Err(DISAGREE),
        ),
        (
            "UPDATE divisions SET first_sentence=9 WHERE division_id=3",
            Err(DISAGREE),
        ),
        (
            "UPDATE divisions SET first_sentence=0,end_sentence=0 WHERE division_id=2",
            Err(
                "InvalidFormat { component: \"provenance.sqlite\", message: \"division starts do not follow source identity order\" }",
            ),
        ),
        (
            "UPDATE divisions SET end_sentence=3 WHERE division_id=0",
            Err(
                "InvalidFormat { component: \"provenance.sqlite\", message: \"division parent ownership or containment is invalid\" }",
            ),
        ),
        (
            "UPDATE divisions SET parent_id=1,first_sentence=5,end_sentence=5 WHERE division_id=2",
            Err(
                "InvalidFormat { component: \"provenance.sqlite\", message: \"division ancestor ownership, order or containment is invalid\" }",
            ),
        ),
        (
            "UPDATE divisions SET division_id=5,parent_id=4 WHERE division_id=3",
            Err(
                "InvalidFormat { component: \"provenance.sqlite\", message: \"dangling authored division parent\" }",
            ),
        ),
        (
            "UPDATE divisions SET end_sentence=17 WHERE division_id=3",
            Err(
                "InvalidFormat { component: \"provenance.sqlite\", message: \"division extent outside realized corpus\" }",
            ),
        ),
        (
            "UPDATE divisions SET document_id=12 WHERE division_id=0",
            Err(
                "InvalidFormat { component: \"provenance.sqlite\", message: \"division extent crosses its owning document\" }",
            ),
        ),
        (
            "UPDATE divisions SET kind='bad kind' WHERE division_id=2",
            Err(
                "Io(Custom { kind: InvalidData, error: \"division kind must contain 1–256 bytes of letters, numbers, underscores or hyphens\" })",
            ),
        ),
        (
            "UPDATE sentence_provenance SET document_id=12 WHERE sentence_id=2",
            Err(OUTSIDE),
        ),
        (
            "UPDATE sentence_provenance SET document_id=11 WHERE sentence_id=6",
            Err(OUTSIDE),
        ),
        (
            "UPDATE sentence_provenance SET document_id=12 WHERE sentence_id=12",
            Err(OUTSIDE),
        ),
        (
            "UPDATE sentence_provenance SET document_id=11,division_ids_json='[0]' WHERE sentence_id=6",
            Err(OUTSIDE),
        ),
        (
            "UPDATE sentence_provenance SET document_id=12 WHERE sentence_id>=12",
            Err(OUTSIDE),
        ),
        (
            "UPDATE sentence_provenance SET document_id=99 WHERE sentence_id=14",
            Err(
                "VerificationMismatch { component: \"provenance.sqlite\", sentence_ordinal: None, message: \"sentence has no document metadata\" }",
            ),
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("provenance.sqlite");
        division_sweep_fixture(&path).await;
        let mut database = connection(&path).await;
        sqlx::query("PRAGMA foreign_keys=OFF")
            .execute(&mut database)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(mutation))
            .bind(&oversized)
            .execute(&mut database)
            .await
            .unwrap();
        database.close().await.unwrap();
        let outcome = ProvenanceView::open(&path, &analysis_identity())
            .await
            .map(|view| view.sentence_count())
            .map_err(|error| format!("{error:?}"));
        assert_eq!(outcome, expected.map_err(str::to_owned), "{mutation}");
    }
}

#[tokio::test]
async fn immutable_view_rejects_interior_gaps_with_intact_endpoints() {
    for sentence in [1, 5, 6, 14] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("provenance.sqlite");
        division_sweep_fixture(&path).await;
        let mut database = connection(&path).await;
        sqlx::query("DELETE FROM sentence_provenance WHERE sentence_id=?")
            .bind(sentence)
            .execute(&mut database)
            .await
            .unwrap();
        database.close().await.unwrap();
        assert!(
            matches!(
                ProvenanceView::open(&path, &analysis_identity()).await,
                Err(CorpusError::SentenceCountMismatch {
                    component: "provenance.sqlite",
                })
            ),
            "missing sentence {sentence}"
        );
    }
}

#[tokio::test]
async fn sentence_text_is_read_across_blocks_and_verified_to_tile_the_sentences() {
    const SENTENCES: u64 = 2 * super::TEXT_BLOCK_SENTENCES as u64 + 7;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    for ordinal in 0..SENTENCES {
        writer
            .push_sentence_with_text(
                &location(ordinal, "paper.md", 0, ordinal),
                &rich(),
                &format!("文{ordinal}"),
            )
            .await
            .unwrap();
    }
    writer.finish(analysis_identity()).await.unwrap();

    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    for ordinal in (0..SENTENCES).rev().chain(0..SENTENCES).step_by(37) {
        assert_eq!(
            view.sentence_analysis(SentenceId::new(ordinal))
                .await
                .unwrap()
                .text,
            format!("文{ordinal}")
        );
    }
    view.validate_stored_analyses().await.unwrap();
    drop(view);

    let mut database = connection(&path).await;
    let blocks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sentence_text")
        .fetch_one(&mut database)
        .await
        .unwrap();
    assert_eq!(blocks, 3);
    sqlx::query("DELETE FROM sentence_text WHERE first_sentence=?")
        .bind(super::TEXT_BLOCK_SENTENCES as i64)
        .execute(&mut database)
        .await
        .unwrap();
    database.close().await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    assert!(view.validate_stored_analyses().await.is_err());
    assert!(
        view.sentence_analysis(SentenceId::new(SENTENCES / 2))
            .await
            .is_err(),
        "a sentence of the removed block is not answered from its neighbour"
    );
}

#[tokio::test]
async fn overlapping_sentence_text_blocks_fail_verification() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    for ordinal in 0..2 {
        writer
            .push_sentence_with_text(
                &location(ordinal, "paper.md", 0, ordinal),
                &rich(),
                &format!("sentence-{ordinal}"),
            )
            .await
            .unwrap();
    }
    writer.finish(analysis_identity()).await.unwrap();
    let mut db = connection(&path).await;
    let shadow = super::candidate::encode(&[super::candidate::CandidateSentence {
        text: "WRONG TEXT".into(),
        surfaces: Vec::new(),
    }])
    .unwrap();
    sqlx::query("INSERT INTO sentence_text(first_sentence, block) VALUES(1, ?)")
        .bind(shadow)
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    let validation = view.validate_stored_analyses().await;
    assert!(
        validation.is_err(),
        "overlapping blocks must fail verification"
    );
}

#[tokio::test]
async fn origin_deduplication_keeps_one_cached_entry() {
    use lingrep_core::analysis::{
        AnalyzerPlan, AnalyzerSession, InputUnitId, NormalizationPolicy, TextUnit, TextUnitKind,
        TextUnitProvenance,
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let plan = lingrep_core::analysis::VibratoPlan::configured(
        lingrep_core::testing::test_tokenizer().clone(),
        std::path::Path::new(&lingrep_core::testing::dictionary_path()),
        [0; 32],
        lingrep_core::analysis::ExtractionProfile::Morphology,
        lingrep_core::analysis::SegmentationMode::Input,
        NormalizationPolicy::Nfc,
    )
    .expect("the test dictionary lexicon enumerates");
    let projection = plan
        .schema()
        .bind_projection(plan.schema().keys().iter().cloned())
        .unwrap();
    let mut session = plan.create_session();
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    for ordinal in 0..1001 {
        writer
            .push_sentence_with_text(&location(ordinal, "paper.md", ordinal, 0), &rich(), "研究")
            .await
            .unwrap();
        let input = TextUnit::admit_with_provenance(
            InputUnitId::new(ordinal),
            TextUnitKind::Sentence,
            "研究",
            NormalizationPolicy::Nfc,
            TextUnitProvenance::new([1; 32], ordinal % 1000, None, [2; 32]),
        )
        .unwrap();
        let analyzed = session
            .analyze_bounded_batch(vec![input], &projection)
            .unwrap()
            .into_inputs()
            .into_vec()
            .pop()
            .unwrap();
        writer
            .attach_analyzed_sentence(ordinal, &analyzed)
            .await
            .unwrap();
        if ordinal == 99 || ordinal == 999 {
            writer.write_batch().await.unwrap();
            assert!(
                writer.origins.iter().count() <= 1,
                "origin cache grows with completed documents"
            );
        }
    }
    assert!(writer.origins.iter().count() <= 1);
    writer.finish(analysis_identity()).await.unwrap();
    let mut database = connection(&path).await;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM input_origins")
        .fetch_one(&mut database)
        .await
        .unwrap();
    assert_eq!(count, 1000, "a nonadjacent repeated origin is reused");
    let ids: Vec<i64> = sqlx::query_scalar("SELECT input_origin_id FROM sentence_provenance WHERE sentence_id IN (0, 1000) ORDER BY sentence_id")
        .fetch_all(&mut database).await.unwrap();
    assert_eq!(ids, [0, 0]);
}

#[tokio::test]
async fn bounded_analysis_skips_large_neighbors_without_caching_the_block() {
    for large_first in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("provenance.sqlite");
        let mut state = 7_u64;
        let large = (0..2 * 1024 * 1024)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                char::from(32 + (state % 95) as u8)
            })
            .collect::<String>();
        let texts = if large_first {
            [&*large, "猫。"]
        } else {
            ["猫。", &*large]
        };
        let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
        for (ordinal, text) in texts.iter().enumerate() {
            writer
                .push_sentence_with_text(
                    &location(ordinal as u64, "paper.md", 0, ordinal as u64),
                    &rich(),
                    text,
                )
                .await
                .unwrap();
        }
        writer.finish(analysis_identity()).await.unwrap();
        let view = ProvenanceView::open(&path, &analysis_identity())
            .await
            .unwrap();
        let big = u64::from(!large_first);
        assert!(
            view.sentence_analysis_bounded(SentenceId::new(big), 128 * 1024)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            view.last_text_block.lock().unwrap().is_none(),
            "a bounded read retained the decoded block"
        );
        let small = view
            .sentence_analysis_bounded(SentenceId::new(1 - big), 128 * 1024)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(small.text, "猫。");
        assert!(view.last_text_block.lock().unwrap().is_none());
        assert_eq!(
            view.sentence_analysis(SentenceId::new(big))
                .await
                .unwrap()
                .text,
            large
        );
    }
}

#[tokio::test]
async fn document_value_distribution_orders_global_frequencies_and_preserves_types() {
    use futures::TryStreamExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("distribution.sqlite");
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    let mut records = (0..125)
        .map(|n| serde_json::json!({"tag":format!("value{n:03}")}))
        .collect::<Vec<_>>();
    records.extend((0..5).map(|_| serde_json::json!({"tag":["zzpopular","zzpopular"]})));
    records.push(serde_json::json!({"tag":[1,"1",true,"true",null,1.0,18446744073709551615_u64]}));
    let count = records.len();
    for (ordinal, metadata) in records.into_iter().enumerate() {
        let mut record = rich();
        record.metadata_json = Some(metadata.to_string());
        writer
            .push_sentence(
                &location(ordinal as u64, "doc.md", ordinal as u64, 0),
                &record,
            )
            .await
            .unwrap();
    }
    for (offset, json) in [
        r#"{"tag":"猫"}"#,
        r#"{"tag":"\u732b"}"#,
        r#"{"tag":["猫","\u732b"]}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let ordinal = (count + offset) as u64;
        let mut record = rich();
        record.metadata_json = Some(json.to_owned());
        writer
            .push_sentence(&location(ordinal, "doc.md", ordinal, 0), &record)
            .await
            .unwrap();
    }
    writer.finish(analysis_identity()).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    let rows = view
        .document_metadata_distribution("tag")
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    assert_eq!(
        rows[0],
        ("text".to_owned(), Some("\"zzpopular\"".to_owned()), 5)
    );
    assert!(rows.windows(2).all(|rows| rows[0].2 >= rows[1].2));
    assert_eq!(
        rows.iter()
            .filter(|(_, value, _)| value.as_deref() == Some("\"猫\""))
            .count(),
        1
    );
    assert!(
        rows.iter()
            .any(|(_, value, documents)| value.as_deref() == Some("\"猫\"") && *documents == 3)
    );
    for value in [
        "1",
        "\"1\"",
        "true",
        "\"true\"",
        "null",
        "1.0",
        "18446744073709551615",
    ] {
        assert!(
            rows.iter()
                .any(|(_, json, documents)| json.as_deref() == Some(value) && *documents == 1),
            "{value}"
        );
    }
    let again = view
        .document_metadata_distribution("tag")
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    assert_eq!(rows, again);
    let temp: i64 = sqlx::query_scalar("PRAGMA temp_store")
        .fetch_one(&view.pool)
        .await
        .unwrap();
    let cache: i64 = sqlx::query_scalar("PRAGMA cache_size")
        .fetch_one(&view.pool)
        .await
        .unwrap();
    assert_eq!((temp, cache), (1, -2048));
    let options = sqlx::query("PRAGMA compile_options")
        .fetch_all(&view.pool)
        .await
        .unwrap();
    assert!(
        !options
            .iter()
            .any(|row| row.get::<String, _>(0) == "TEMP_STORE=3")
    );
}

#[tokio::test]
async fn a_rejected_provenance_write_is_an_io_error_naming_the_database() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let options = SqliteConnectOptions::new().filename(&path);
    let mut writer = SqliteConnection::connect_with(&options.clone().create_if_missing(true))
        .await
        .unwrap();
    sqlx::raw_sql("CREATE TABLE t(x)")
        .execute(&mut writer)
        .await
        .unwrap();
    writer.close().await.unwrap();
    let mut reader = SqliteConnection::connect_with(&options.read_only(true))
        .await
        .unwrap();
    let rejected = sqlx::raw_sql("INSERT INTO t VALUES(1)")
        .execute(&mut reader)
        .await
        .unwrap_err();

    let error = super::writer_database(&path, rejected);

    assert_eq!(error.code(), "io");
    assert!(!error.is_artifact_corruption());
    let message = error.to_string();
    assert!(
        message.contains(&format!("cannot write '{}'", path.display())),
        "{message}"
    );
    assert!(message.contains("readonly database"), "{message}");
}

fn assert_io_error_naming(error: &CorpusError, path: &Path, reason: &str) {
    assert_eq!(error.code(), "io");
    assert!(!error.is_artifact_corruption());
    let message = error.to_string();
    assert!(
        message.contains(&format!("cannot write '{}'", path.display())),
        "{message}"
    );
    assert!(message.contains(reason), "{message}");
}

#[tokio::test]
async fn a_full_provenance_database_is_a_storage_full_error() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let mut writer = SqliteConnection::connect_with(&options).await.unwrap();
    sqlx::raw_sql("CREATE TABLE t(x); PRAGMA max_page_count=4;")
        .execute(&mut writer)
        .await
        .unwrap();
    let full = sqlx::raw_sql("INSERT INTO t VALUES(zeroblob(65536))")
        .execute(&mut writer)
        .await
        .unwrap_err();
    writer.close().await.unwrap();

    let error = super::writer_database(&path, full);

    assert_io_error_naming(&error, &path, "full");
    let CorpusError::Io(io) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(io.kind(), std::io::ErrorKind::StorageFull);
}

#[tokio::test]
async fn a_wal_checkpoint_blocked_by_a_reader_is_an_io_error_naming_the_database() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provenance.sqlite");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(std::time::Duration::ZERO);
    let mut writer = SqliteConnection::connect_with(&options).await.unwrap();
    sqlx::raw_sql("CREATE TABLE t(x); INSERT INTO t VALUES(1);")
        .execute(&mut writer)
        .await
        .unwrap();
    let mut reader = SqliteConnection::connect_with(&options).await.unwrap();
    sqlx::raw_sql("BEGIN; SELECT * FROM t;")
        .execute(&mut reader)
        .await
        .unwrap();
    sqlx::raw_sql("INSERT INTO t VALUES(2)")
        .execute(&mut writer)
        .await
        .unwrap();

    let blocked = crate::fs_capability::leave_wal(writer, &options)
        .await
        .unwrap_err();
    reader.close().await.unwrap();

    assert_io_error_naming(&super::writer_database(&path, blocked), &path, "checkpoint");
}

#[tokio::test]
async fn a_journal_mode_that_stays_out_of_delete_is_an_io_error_naming_the_database() {
    // An in-memory database keeps journal_mode=memory and returns it for
    // journal_mode=DELETE, as SQLite returns the unchanged mode for any switch
    // that does not take effect.
    let options: SqliteConnectOptions = "sqlite::memory:".parse().unwrap();
    let connection = SqliteConnection::connect_with(&options).await.unwrap();
    let path = Path::new("provenance.sqlite");

    let unchanged = crate::fs_capability::leave_wal(connection, &options)
        .await
        .unwrap_err();

    assert_io_error_naming(
        &super::writer_database(path, unchanged),
        path,
        "journal mode",
    );
}

#[tokio::test]
async fn section_membership_orders_spilled_spans_and_unions_repeated_labels() {
    use lingrep_core::{execution::CancellationFlag, spill::TempBudget};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("section-sweep.sqlite");
    drop(coverage_view(&path).await);
    let mut database = connection(&path).await;
    sqlx::query("INSERT INTO region_spans VALUES (-1,'m',1,3)")
        .execute(&mut database)
        .await
        .unwrap();
    database.close().await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    let budget = Arc::new(TempBudget::new(u64::MAX));
    let cancel = CancellationFlag::new();
    let (labels, mut spans) = crate::SectionSpans::read(&view, 1, Arc::clone(&budget), &cancel)
        .await
        .unwrap();
    assert_eq!(labels, ["m", "b", "n", "a"]);
    assert!(budget.peak_used_bytes() > 0);
    for (ordinal, expected) in [(0, [0, 1, 3]), (2, [0, 1, 2])] {
        let mut slots = spans.active_slots(ordinal).unwrap().to_vec();
        slots.sort_unstable();
        assert_eq!(slots, expected);
    }
    drop(spans);
    assert_eq!(budget.used_bytes(), 0);
    assert!(
        crate::SectionSpans::read(&view, 1, Arc::new(TempBudget::new(1)), &cancel)
            .await
            .is_err()
    );
    let (_, mut pending) = crate::SectionSpans::read(&view, 1, Arc::clone(&budget), &cancel)
        .await
        .unwrap();
    cancel.cancel();
    assert_eq!(
        pending.active_slots(2).unwrap_err().kind(),
        std::io::ErrorKind::Interrupted
    );
    drop(pending);
    assert!(
        matches!(crate::SectionSpans::read(&view, 1, Arc::clone(&budget), &cancel).await,
        Err(CorpusError::Io(error)) if error.kind()==std::io::ErrorKind::Interrupted)
    );
    assert_eq!(budget.used_bytes(), 0);
}

#[tokio::test]
async fn section_membership_accepts_labels_beyond_the_web_stream_limit() {
    use lingrep_core::{execution::CancellationFlag, spill::TempBudget};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("long-label.sqlite");
    let label = "本".repeat(22000);
    let mut writer = ProvenanceWriter::create(&path, &[]).await.unwrap();
    writer
        .push_sentence(
            &location(0, "paper.md", 0, 0),
            &RichSentenceMetadata {
                region_labels: vec![label.clone()].into_boxed_slice(),
                ..rich()
            },
        )
        .await
        .unwrap();
    writer.finish(analysis_identity()).await.unwrap();
    let view = ProvenanceView::open(&path, &analysis_identity())
        .await
        .unwrap();
    let (labels, mut spans) = crate::SectionSpans::read(
        &view,
        2,
        Arc::new(TempBudget::new(0)),
        &CancellationFlag::new(),
    )
    .await
    .unwrap();
    assert_eq!(labels, [label]);
    assert_eq!(spans.active_slots(0).unwrap(), [0]);
}
