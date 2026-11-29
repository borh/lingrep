#![allow(clippy::unwrap_used)]

use lingrep_core::analysis::{
    AnalysisError, AnalyzerPlan, AnalyzerSession, ExtractionProfile, InputUnitId,
    JapaneseSegmentationPolicy, NormalizationPolicy, SegmentationMode, TextUnit, TextUnitKind,
    VibratoPlan,
};
use lingrep_core::token_match::{
    AttributeKey, AttributeKind, DenseStorageKind, TokenAttributeIndex, TokenSchema,
};

fn sentence(id: u64, text: &str) -> TextUnit {
    TextUnit::sentence(InputUnitId::new(id), text, NormalizationPolicy::None).unwrap()
}

#[test]
fn vibrato_session_returns_ordered_source_aligned_sentences() {
    let plan = VibratoPlan::new(
        lingrep_core::testing::test_tokenizer().clone(),
        std::path::Path::new(&lingrep_core::testing::dictionary_path()),
    )
    .expect("the test dictionary lexicon enumerates");
    let projection = plan
        .schema()
        .bind_projection([
            TokenAttributeIndex::Orth,
            TokenAttributeIndex::Lemma,
            TokenAttributeIndex::Pos,
        ])
        .unwrap();
    assert!(
        projection
            .kinds()
            .iter()
            .all(|kind| *kind == AttributeKind::Scalar)
    );
    let mut session = plan.create_session();

    let batch = session
        .analyze_bounded_batch(
            vec![sentence(10, "猫が走る。"), sentence(11, "犬も眠る。")],
            &projection,
        )
        .unwrap();

    assert_eq!(batch.inputs().len(), 2);
    for (expected_id, analyzed_input) in [10, 11].into_iter().zip(batch.inputs()) {
        assert_eq!(analyzed_input.input().id(), InputUnitId::new(expected_id));
        assert_eq!(analyzed_input.sentences().len(), 1);
        let analyzed = &analyzed_input.sentences()[0];
        assert_eq!(analyzed.analyzer_sentence_ordinal(), 0);
        assert_eq!(
            analyzed_input
                .input()
                .slice(analyzed.source_range())
                .unwrap(),
            analyzed_input.input().text()
        );
        assert_eq!(analyzed.surface_tokens().len(), analyzed.words().len());
        assert_eq!(analyzed.words().storage_kind(), DenseStorageKind::Scalars);
        for (index, surface) in analyzed.surface_tokens().iter().enumerate() {
            assert!(
                !analyzed_input
                    .input()
                    .slice(surface.source_range())
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(surface.word_range(), index as u32..index as u32 + 1);
        }
    }
}

#[test]
fn vibrato_result_is_invariant_to_bounded_batch_partitioning() {
    let plan = VibratoPlan::new(
        lingrep_core::testing::test_tokenizer().clone(),
        std::path::Path::new(&lingrep_core::testing::dictionary_path()),
    )
    .expect("the test dictionary lexicon enumerates");
    let projection = plan
        .schema()
        .bind_projection([TokenAttributeIndex::Orth, TokenAttributeIndex::Lemma])
        .unwrap();
    let inputs = vec![sentence(20, "雨が降る。"), sentence(21, "風が吹く。")];
    let mut together_session = plan.create_session();
    let together = together_session
        .analyze_bounded_batch(inputs.clone(), &projection)
        .unwrap();
    let mut split_session = plan.create_session();
    let split: Vec<_> = inputs
        .into_iter()
        .map(|input| {
            split_session
                .analyze_bounded_batch(vec![input], &projection)
                .unwrap()
                .into_inputs()
                .into_vec()
                .pop()
                .unwrap()
        })
        .collect();

    assert_eq!(together.inputs(), split);
}

#[test]
fn vibrato_rejects_segment_input_and_non_native_scalar_projection() {
    let plan = VibratoPlan::new(
        lingrep_core::testing::test_tokenizer().clone(),
        std::path::Path::new(&lingrep_core::testing::dictionary_path()),
    )
    .expect("the test dictionary lexicon enumerates");
    let native = plan
        .schema()
        .bind_projection([TokenAttributeIndex::Orth])
        .unwrap();
    let segment = TextUnit::admit(
        InputUnitId::new(30),
        TextUnitKind::Segment,
        "sentence segmentation is upstream",
        NormalizationPolicy::None,
    )
    .unwrap();
    let mut session = plan.create_session();
    assert!(matches!(
        session.analyze_bounded_batch(vec![segment], &native),
        Err(AnalysisError::WrongInputKind)
    ));

    let dynamic_schema = TokenSchema::from_keys(["provider.scalar9"]).unwrap();
    let dynamic = dynamic_schema
        .bind_projection([AttributeKey::new("provider.scalar9").unwrap()])
        .unwrap();
    assert!(matches!(
        session.analyze_bounded_batch(vec![sentence(31, "猫")], &dynamic),
        Err(AnalysisError::UnsupportedProjection)
    ));
}

#[test]
fn native_japanese_segmentation_reports_byte_ranges_in_normalized_text() {
    let unit = TextUnit::admit(
        InputUnitId::new(40),
        TextUnitKind::Segment,
        " \u{3000}e\u{301}。猫！？\n猫！？ ",
        NormalizationPolicy::Nfc,
    )
    .unwrap();
    let policy = JapaneseSegmentationPolicy::V2;
    let ranges = policy.sentence_ranges(&unit).unwrap();
    assert_eq!(policy.sentence_count(&unit), 3);
    assert_eq!(
        ranges
            .iter()
            .map(|range| range.start()..range.end())
            .collect::<Vec<_>>(),
        [0..9, 9..18, 19..29],
    );
    assert_eq!(
        ranges
            .iter()
            .map(|range| unit.slice(*range).unwrap())
            .collect::<Vec<_>>(),
        [" \u{3000}é。", "猫！？", "猫！？ "],
    );
}

#[test]
fn vibrato_analyzer_mode_groups_multiple_sentences_under_one_segment() {
    let plan = VibratoPlan::with_mode(
        lingrep_core::testing::test_tokenizer().clone(),
        std::path::Path::new(&lingrep_core::testing::dictionary_path()),
        SegmentationMode::Analyzer,
    )
    .expect("the test dictionary lexicon enumerates");
    let projection = plan
        .schema()
        .bind_projection([TokenAttributeIndex::Orth])
        .unwrap();
    let input = TextUnit::admit(
        InputUnitId::new(50),
        TextUnitKind::Segment,
        "猫。犬！",
        NormalizationPolicy::None,
    )
    .unwrap();
    let mut session = plan.create_session();
    let batch = session
        .analyze_bounded_batch(vec![input], &projection)
        .unwrap();
    let analyzed = &batch.inputs()[0];
    assert_eq!(analyzed.input().text(), "猫。犬！");
    assert_eq!(analyzed.sentences().len(), 2);
    assert_eq!(
        analyzed
            .sentences()
            .iter()
            .map(|sentence| analyzed.input().slice(sentence.source_range()).unwrap())
            .collect::<Vec<_>>(),
        ["猫。", "犬！"]
    );
}

fn vibrato_batch(
    segmentation: SegmentationMode,
    inputs: Vec<TextUnit>,
) -> lingrep_core::analysis::ValidatedAnalysisBatch {
    let plan = VibratoPlan::with_mode(
        lingrep_core::testing::test_tokenizer().clone(),
        std::path::Path::new(&lingrep_core::testing::dictionary_path()),
        segmentation,
    )
    .expect("the test dictionary lexicon enumerates");
    let projection = plan
        .schema()
        .bind_projection(plan.schema().keys().iter().cloned())
        .unwrap();
    plan.create_session()
        .analyze_bounded_batch(inputs, &projection)
        .unwrap()
}

#[test]
fn vibrato_input_segmentation_batch_matches_snapshot() {
    insta::assert_debug_snapshot!(vibrato_batch(
        SegmentationMode::Input,
        vec![
            sentence(60, "ＡＢＣで猫が走った。"),
            sentence(61, "ｶﾀｶﾅも読む")
        ],
    ));
}

#[test]
fn vibrato_analyzer_segmentation_batch_matches_snapshot() {
    let segment = |id, text| {
        TextUnit::admit(
            InputUnitId::new(id),
            TextUnitKind::Segment,
            text,
            NormalizationPolicy::None,
        )
        .unwrap()
    };
    insta::assert_debug_snapshot!(vibrato_batch(
        SegmentationMode::Analyzer,
        vec![segment(70, "猫。ＡＢＣが走る！末尾"), segment(71, "")],
    ));
}

#[test]
fn vibrato_rejects_input_normalization_and_projection_schema_other_than_its_own() {
    let morphology = VibratoPlan::new(
        lingrep_core::testing::test_tokenizer().clone(),
        std::path::Path::new(&lingrep_core::testing::dictionary_path()),
    )
    .expect("the test dictionary lexicon enumerates");
    let morphology_projection = morphology
        .schema()
        .bind_projection([AttributeKey::new("surface").unwrap()])
        .unwrap();
    let nfc = TextUnit::sentence(InputUnitId::new(90), "猫", NormalizationPolicy::Nfc).unwrap();
    assert!(matches!(
        morphology
            .create_session()
            .analyze_bounded_batch(vec![nfc], &morphology_projection),
        Err(AnalysisError::InvalidAlignment)
    ));

    let tokenize = morphology.reconfigured(
        [0; 32],
        ExtractionProfile::Tokenize,
        SegmentationMode::Input,
        NormalizationPolicy::None,
    );
    assert!(matches!(
        tokenize
            .create_session()
            .analyze_bounded_batch(vec![sentence(91, "猫")], &morphology_projection),
        Err(AnalysisError::UnsupportedProjection)
    ));
}
