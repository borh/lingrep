#![allow(clippy::unwrap_used)]
//! Contract tests for sibling artifact scanning and build-reuse classification.

use std::{fs, path::Path, path::PathBuf, sync::Arc};

use lingrep_core::{
    analysis::{
        AnalyzerDescriptor, AnalyzerFamily, ExtractionProfile, NormalizationPolicy,
        SegmentationMode,
    },
    spill::TempBudget,
    token_match::TokenSchema,
};
use lingrep_corpus::{
    AdmissionIdentity, AnalysisInputs, AnalyzerRecord, BuildConfig, BuildOutcome, CorpusBuilder,
    DictionaryFingerprint, IdentityScheme, ReaderIdentity, Realization, RealizationRequest,
    SiblingScan, SourceIdentity, TrustClass, canonical_artifact_path, vibrato_fixture_descriptor,
};

use crate::artifact::{add_document, discovery_for};
use crate::support::source_document;

fn variant_descriptor() -> AnalyzerDescriptor {
    AnalyzerDescriptor::new(
        AnalyzerFamily::Vibrato,
        ExtractionProfile::Morphology,
        SegmentationMode::Input,
        NormalizationPolicy::Nfc,
        "ja",
        "input-unit",
        [0xf1; 32],
        [0xf2; 32],
        [0xf3; 32],
        [0xf4; 32],
        [0xf5; 32],
        [0xaa; 32],
        TokenSchema::unidic_morphology().digest(),
    )
    .unwrap()
}

fn inputs(descriptor: &AnalyzerDescriptor) -> AnalysisInputs {
    AnalysisInputs::new(
        ReaderIdentity::from_bytes([1; 32]),
        AdmissionIdentity::from_bytes([2; 32]),
        descriptor,
    )
}

struct Built {
    path: PathBuf,
    source: SourceIdentity,
}

async fn build_realization(
    directory: &Path,
    root: &Path,
    descriptor: &AnalyzerDescriptor,
    content: &[u8],
) -> Built {
    let staging = directory.join(format!("staging-{}.lingcorpus", content.len()));
    let staging = unique(staging);
    let documents = [source_document(0, "a.md", 0, false)];
    let mut builder = CorpusBuilder::begin(
        BuildConfig {
            analysis: inputs(descriptor),
            analyzer: AnalyzerRecord::from_descriptor(descriptor),
            dictionary: DictionaryFingerprint::from_bytes([3; 32]),
            trust: TrustClass::LocallyExecuted,
            temp_budget: Arc::new(TempBudget::new(16 * 1024 * 1024)),
            sentence_metadata_keys: Vec::new(),
        },
        &staging,
    )
    .unwrap();
    add_document(&mut builder, &documents[0], content, 0).await;
    let artifact = builder.finish(discovery_for(&documents)).unwrap();
    let source = *artifact.source_identity();
    let path = canonical_artifact_path(
        root,
        artifact.analysis_identity(),
        TrustClass::LocallyExecuted,
    );
    drop(artifact);
    fs::rename(&staging, &path).unwrap();

    Built { path, source }
}

fn unique(path: PathBuf) -> PathBuf {
    let mut candidate = path.clone();
    let mut index = 0;
    while candidate.exists() {
        index += 1;
        candidate = path.with_file_name(format!("staging-{index}.lingcorpus"));
    }
    candidate
}

fn request<'a>(
    source: SourceIdentity,
    analysis: &'a AnalysisInputs,
    analyzer: &'a AnalyzerRecord,
    destination: &'a Path,
) -> RealizationRequest<'a> {
    RealizationRequest {
        source_identity: source,
        analysis,
        analyzer,
        trust: TrustClass::LocallyExecuted,
        destination,
    }
}

#[test]
fn a_bare_relative_name_resolves_to_the_current_directory() {
    use lingrep_corpus::containing_directory;
    assert_eq!(
        containing_directory(Path::new("corpus.jsonl")),
        Path::new(".")
    );
    assert_eq!(containing_directory(Path::new("corpus")), Path::new("."));
    assert_eq!(
        containing_directory(Path::new("data/corpus.jsonl")),
        Path::new("data")
    );
    assert_eq!(
        containing_directory(Path::new("/data/corpus.jsonl")),
        Path::new("/data")
    );
    assert_eq!(containing_directory(Path::new("/")), Path::new("."));
}

fn fresh_destination(directory: &Path) -> PathBuf {
    directory.join("absent.g6.a1.aa.locally-executed.lingcorpus")
}

#[tokio::test]
async fn an_exact_current_realization_is_reused_at_its_current_path() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.jsonl");
    let descriptor = vibrato_fixture_descriptor();
    let built = build_realization(directory.path(), &root, &descriptor, b"alpha").await;

    let report = SiblingScan::scan(directory.path()).unwrap();
    assert_eq!(report.realizations.len(), 1);
    assert_eq!(report.realizations[0].scheme, IdentityScheme::V1);
    assert!(report.diagnostics.is_empty());

    let analysis = inputs(&descriptor);
    let analyzer = AnalyzerRecord::from_descriptor(&descriptor);
    let destination = fresh_destination(directory.path());
    match Realization::classify(
        &request(built.source, &analysis, &analyzer, &destination),
        &report,
    ) {
        BuildOutcome::ExactReuse(path) => assert_eq!(path, built.path),
        other => panic!("expected reuse of the current artifact, got {other:?}"),
    }
}

#[tokio::test]
async fn a_current_realization_with_a_different_analyzer_is_never_reused() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.jsonl");
    let stored = variant_descriptor();
    let built = build_realization(directory.path(), &root, &stored, b"alpha").await;

    let report = SiblingScan::scan(directory.path()).unwrap();
    let requested = vibrato_fixture_descriptor();
    let analysis = inputs(&requested);
    let analyzer = AnalyzerRecord::from_descriptor(&requested);
    let destination = fresh_destination(directory.path());
    match Realization::classify(
        &request(built.source, &analysis, &analyzer, &destination),
        &report,
    ) {
        BuildOutcome::SiblingOf(siblings) => {
            assert_eq!(siblings.len(), 1);
            assert_eq!(siblings[0].path, built.path);
            assert_ne!(
                siblings[0].analyzer.semantic_identity,
                analyzer.semantic_identity
            );
        }
        other => panic!("expected a sibling report, got {other:?}"),
    }
}

#[tokio::test]
async fn changed_source_content_requires_a_fresh_realization() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.jsonl");
    let descriptor = vibrato_fixture_descriptor();
    build_realization(directory.path(), &root, &descriptor, b"alpha").await;
    let elsewhere = tempfile::tempdir().unwrap();
    let other = build_realization(
        elsewhere.path(),
        &elsewhere.path().join("corpus.jsonl"),
        &descriptor,
        b"changed content",
    )
    .await;

    let report = SiblingScan::scan(directory.path()).unwrap();
    let analysis = inputs(&descriptor);
    let analyzer = AnalyzerRecord::from_descriptor(&descriptor);
    let destination = fresh_destination(directory.path());
    match Realization::classify(
        &request(other.source, &analysis, &analyzer, &destination),
        &report,
    ) {
        BuildOutcome::Fresh => assert_eq!(report.realizations.len(), 1),
        other => panic!("expected a fresh realization, got {other:?}"),
    }
}

#[tokio::test]
async fn a_damaged_sibling_is_a_diagnostic_and_the_rest_still_appear() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.jsonl");
    let descriptor = vibrato_fixture_descriptor();
    let good = build_realization(directory.path(), &root, &descriptor, b"alpha").await;
    let damaged = build_realization(
        directory.path(),
        &directory.path().join("other.jsonl"),
        &variant_descriptor(),
        b"alpha",
    )
    .await;
    fs::write(damaged.path.join("manifest.json"), b"{ truncated").unwrap();

    let report = SiblingScan::scan(directory.path()).unwrap();
    assert_eq!(
        report.realizations.len(),
        1,
        "the readable sibling survives"
    );
    assert_eq!(report.realizations[0].path, good.path);
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].0, damaged.path);

    let analysis = inputs(&descriptor);
    let analyzer = AnalyzerRecord::from_descriptor(&descriptor);
    let destination = fresh_destination(directory.path());
    assert!(matches!(
        Realization::classify(
            &request(good.source, &analysis, &analyzer, &destination),
            &report
        ),
        BuildOutcome::ExactReuse(_)
    ));
}

#[tokio::test]
async fn a_sibling_whose_component_is_truncated_is_not_reuse() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.jsonl");
    let descriptor = vibrato_fixture_descriptor();
    let built = build_realization(directory.path(), &root, &descriptor, b"alpha").await;
    let tokens = built.path.join("tokens.v1.zst");
    let mut bytes = fs::read(&tokens).unwrap();
    bytes.truncate(bytes.len() - 16);
    fs::write(&tokens, bytes).unwrap();

    let report = SiblingScan::scan(directory.path()).unwrap();
    assert_eq!(
        report.realizations.len(),
        1,
        "manifest still parses despite truncated token component"
    );

    let analysis = inputs(&descriptor);
    let analyzer = AnalyzerRecord::from_descriptor(&descriptor);
    let destination = fresh_destination(directory.path());
    assert!(
        !matches!(
            Realization::classify(
                &request(built.source, &analysis, &analyzer, &destination),
                &report
            ),
            BuildOutcome::ExactReuse(_)
        ),
        "a candidate that cannot open is not reuse"
    );
}

#[tokio::test]
async fn reuse_does_not_hash_components() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.jsonl");
    let descriptor = vibrato_fixture_descriptor();
    let built = build_realization(directory.path(), &root, &descriptor, b"alpha").await;

    // Flip a byte in the lazily-decoded token block payload without changing file length or headers.
    let tokens = built.path.join("tokens.v1.zst");
    let mut bytes = fs::read(&tokens).unwrap();
    let schema_len = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
    bytes[128 + schema_len] ^= 1;
    fs::write(&tokens, bytes).unwrap();

    let report = SiblingScan::scan(directory.path()).unwrap();
    let analysis = inputs(&descriptor);
    let analyzer = AnalyzerRecord::from_descriptor(&descriptor);
    let destination = fresh_destination(directory.path());
    assert!(matches!(
        Realization::classify(
            &request(built.source, &analysis, &analyzer, &destination),
            &report
        ),
        BuildOutcome::ExactReuse(_)
    ));
}

#[tokio::test]
async fn an_occupied_destination_with_a_contradictory_identity_is_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.jsonl");
    let stored = variant_descriptor();
    let built = build_realization(directory.path(), &root, &stored, b"alpha").await;

    let report = SiblingScan::scan(directory.path()).unwrap();
    let requested = vibrato_fixture_descriptor();
    let analysis = inputs(&requested);
    let analyzer = AnalyzerRecord::from_descriptor(&requested);
    match Realization::classify(
        &request(built.source, &analysis, &analyzer, &built.path),
        &report,
    ) {
        BuildOutcome::ContradictoryDestination(path) => assert_eq!(path, built.path),
        other => panic!("expected ContradictoryDestination, got {other:?}"),
    }
}

#[tokio::test]
async fn the_scan_is_bounded_non_recursive_and_rejects_a_symlinked_root() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.jsonl");
    let descriptor = vibrato_fixture_descriptor();
    build_realization(directory.path(), &root, &descriptor, b"alpha").await;

    fs::write(directory.path().join("notes.txt"), b"unrelated").unwrap();
    fs::create_dir(directory.path().join("plain-directory")).unwrap();
    fs::write(
        directory.path().join("decoy.lingcorpus"),
        b"a file, not a directory",
    )
    .unwrap();
    let nested = directory.path().join("nested");
    fs::create_dir(&nested).unwrap();
    build_realization(&nested, &nested.join("inner.jsonl"), &descriptor, b"alpha").await;

    let report = SiblingScan::scan(directory.path()).unwrap();
    assert_eq!(
        report.realizations.len(),
        1,
        "the nested realization is not this directory's"
    );
    assert!(
        report.diagnostics.is_empty(),
        "skipped names are not defects"
    );

    let link = directory.path().join("link");
    std::os::unix::fs::symlink(directory.path(), &link).unwrap();
    assert!(SiblingScan::scan(&link).is_err());
}
