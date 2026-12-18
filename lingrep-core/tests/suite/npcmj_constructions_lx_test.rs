//! `patterns/phrase-structure/npcmj-constructions.lx` over `adapter.py
//! import-npcmj` output for these two trees, abbreviated:
//!
//! ```text
//! (IP-MAT (IP-ADV-SCON-CND (PP-SBJ 雨 が) 降れ ば) 、 (NP-SBJ *speaker*)
//!         (CP-THT-OB1 (IP-SUB (PP-SBJ 彼 は) (PP-OB1 本 を) (NP-MSR;*OB1* 全部) 読ん だ) と)
//!         思う 。)
//! (IP-MAT (NP-SBJ *pro*) (PP-CZZ 学生 に)
//!         (PP-OB1 (NP (IP-REL (NP-OB1 *T*) (PP-SBJ 先生 が) 書い た) 本) を)
//!         読ま せ た 。)
//! ```

use crate::support::matched;
use lingrep_core::corpus::conllu;
use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};

#[test]
fn constructions_are_found_by_phrase_function_empty_category_and_content_head() {
    let catalog = compile_catalog(
        PatternSource::named(
            "npcmj-constructions.lx",
            include_str!("../../../patterns/phrase-structure/npcmj-constructions.lx"),
        ),
        CompileLimits::default(),
    )
    .expect("the NPCMJ catalog compiles")
    .matcher;
    let bound = catalog
        .bind(&conllu::token_schema())
        .expect("the NPCMJ catalog binds to CoNLL-U");
    let matches: Vec<_> = conllu::Reader::new(
        include_str!("../fixtures/npcmj-constructions.conllu").as_bytes(),
        "npcmj-constructions.conllu",
    )
    .map(|sentence| {
        let sentence = sentence.expect("the fixture parses");
        let tokens = sentence
            .project(bound.projection())
            .expect("the fixture projects");
        bound.find_matches(&tokens).expect("matching succeeds")
    })
    .collect();
    assert_eq!(
        matches,
        [
            vec![
                matched("subject_marking", 0, 2, &[("phrase", 0, 2)]),
                matched("conditional_clause", 0, 4, &[("clause", 0, 4)]),
                matched("subordinate_clause", 0, 4, &[("clause", 0, 4)]),
                matched("subject_marking", 5, 7, &[("phrase", 5, 7)]),
                matched("object_marking", 7, 9, &[("phrase", 7, 9)]),
                matched(
                    "floating_object_quantifier",
                    9,
                    10,
                    &[("quantifier", 9, 10)]
                ),
                matched(
                    "that_complement",
                    10,
                    14,
                    &[("complement", 10, 11), ("predicate", 13, 14)]
                ),
                matched("null_subject_speaker", 13, 14, &[("predicate", 13, 14)]),
            ],
            vec![
                matched("causee_marking", 0, 2, &[("phrase", 0, 2)]),
                matched("subject_marking", 2, 4, &[("phrase", 2, 4)]),
                matched("object_marking", 2, 8, &[("phrase", 2, 8)]),
                matched(
                    "relative_object_gap",
                    4,
                    7,
                    &[("predicate", 4, 5), ("noun", 6, 7)]
                ),
                matched("null_subject_pro", 8, 9, &[("predicate", 8, 9)]),
            ],
        ]
    );
}
