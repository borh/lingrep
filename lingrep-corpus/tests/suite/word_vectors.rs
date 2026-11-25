#![allow(clippy::unwrap_used)]

use lingrep_core::fsm::{NearQuery, SimilarityThreshold, WordVectors};
use lingrep_corpus::word_vectors::{VectorTable, pack_word_vectors};
use std::fs;
use tempfile::tempdir;

#[test]
fn packed_vectors_preserve_text_results() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("source");
    fs::create_dir(&source).unwrap();
    let rows = "7 2\n研究 1 0\nzero 0 0\nzero 1 0\n共有 0 1\n共有 .8 .6\n反対 -1 0\n近い .8 .6\n";
    fs::write(source.join("vectors.vec"), rows).unwrap();
    let original = blake3::hash(rows.as_bytes()).to_hex().to_string();
    let provenance = serde_json::json!({
        "resource": "fixture", "attribute": "unidic.orthbase",
        "vocabulary_sources": ["fixture"], "selection": "all", "encoding": "test vectors"
    });
    fs::write(
        source.join("manifest.json"),
        serde_json::to_vec(&serde_json::json!({
            "schema": "lingrep.word-vectors/v1", "blake3": original, "provenance": provenance
        }))
        .unwrap(),
    )
    .unwrap();

    let destination = directory.path().join("packed");
    pack_word_vectors(&source, &destination).unwrap();
    assert!(pack_word_vectors(&source, &destination).is_err());
    let text = VectorTable::open(&source).unwrap();
    let packed = VectorTable::open(&destination).unwrap();
    assert_eq!(text.provenance(), packed.provenance());
    assert_ne!(text.digest(), packed.digest());

    let words = ["研究", "共有", "zero", "missing"];
    let vectors = text.unit_vectors(&words).unwrap();
    assert_eq!(packed.unit_vectors(&words).unwrap(), vectors);
    let seeds = vectors
        .iter()
        .filter_map(Option::as_deref)
        .collect::<Vec<_>>();
    for minimum in [-1_000_000, 0, 800_000, 800_001, 1_000_000] {
        let expected = text.scan(&seeds, |_, value| value >= minimum).unwrap();
        let actual = packed.scan(&seeds, |_, value| value >= minimum).unwrap();
        assert_eq!(actual.hits, expected.hits);
        assert_eq!(actual.values, expected.values);
        assert_eq!(actual.values_without_vector, expected.values_without_vector);
    }
    let queries: Vec<_> = words
        .iter()
        .map(|word| NearQuery {
            word: (*word).into(),
            threshold: SimilarityThreshold::parse("0.8").unwrap(),
        })
        .collect();
    assert_eq!(
        text.similar_values(&queries).unwrap(),
        packed.similar_values(&queries).unwrap()
    );

    drop(packed);
    let payload = destination.join("vectors.f64");
    let mut bytes = fs::read(&payload).unwrap();
    bytes[0] ^= 1;
    fs::write(&payload, &bytes).unwrap();
    assert!(
        VectorTable::open(&destination)
            .err()
            .unwrap()
            .to_string()
            .contains("BLAKE3")
    );

    let manifest = destination.join("manifest.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    value["blake3"] = blake3::hash(&bytes).to_hex().to_string().into();
    fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(
        VectorTable::open(&destination)
            .err()
            .unwrap()
            .to_string()
            .contains("header")
    );
}
