use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};

const RESEARCH_DEFINITION_COUNT: usize = 83;
const APPROXIMATED_DEFINITIONS: &[&str] = &[];

fn compile_fixture() -> lingrep_core::fsm::CompileOutput {
    compile_catalog(
        PatternSource::named(
            "patterns/discourse/sentence-final-experimental.lx",
            include_str!("../../../patterns/discourse/sentence-final-experimental.lx"),
        ),
        CompileLimits::default(),
    )
    .expect("experimental SF lingrep patterns must compile strictly")
}

#[test]
fn overlapping_sentence_final_forms_publish_one_record_per_occurrence() {
    use lingrep_core::fsm::Match;
    use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};

    let matcher = compile_fixture().matcher;
    type Case = (
        &'static str,
        &'static [(&'static str, &'static str, &'static str)],
        std::ops::Range<usize>,
    );
    let cases: &[Case] = &[
        (
            "よう",
            &[
                ("よう", "様", "NOUN"),
                ("で", "だ", "AUX"),
                ("ある", "有る", "VERB"),
            ],
            0..1,
        ),
        (
            "ということ",
            &[
                ("と", "と", "ADP"),
                ("いう", "言う", "VERB"),
                ("こと", "事", "NOUN"),
                ("で", "だ", "AUX"),
                ("ある", "有る", "VERB"),
            ],
            0..3,
        ),
        (
            "わけ",
            &[
                ("わけ", "訳", "NOUN"),
                ("で", "だ", "AUX"),
                ("ある", "有る", "VERB"),
            ],
            0..1,
        ),
        (
            "のである",
            &[
                ("の", "の", "SCONJ"),
                ("で", "だ", "AUX"),
                ("ある", "有る", "VERB"),
            ],
            0..3,
        ),
        (
            "であろう",
            &[("で", "だ", "AUX"), ("あろう", "有る", "VERB")],
            0..2,
        ),
        (
            "と見られる",
            &[
                ("と", "と", "ADP"),
                ("見", "見る", "VERB"),
                ("られる", "られる", "AUX"),
            ],
            0..3,
        ),
        (
            "とみられる",
            &[
                ("と", "と", "ADP"),
                ("み", "見る", "VERB"),
                ("られる", "られる", "AUX"),
            ],
            0..3,
        ),
        (
            "たい",
            &[
                ("さ", "為る", "VERB"),
                ("せ", "せる", "AUX"),
                ("たい", "たい", "AUX"),
            ],
            0..3,
        ),
    ];
    let alternatives = [
        "よう",
        "ということ",
        "わけ",
        "のだ",
        "のである",
        "だろう",
        "であろう",
        "と見られる",
        "とみられる",
        "たい",
    ];
    for (name, words, span) in cases {
        let tokens = words
            .iter()
            .map(|&(text, lemma, pos)| {
                let mut token = TokenInfo::default()
                    .with_orth(text)
                    .with_lemma(lemma)
                    .with_pos(pos);
                if text == "いう" {
                    token.set(TokenAttributeIndex::OrthBase, "いう".into());
                }
                token
            })
            .collect::<Vec<_>>();
        let matches = matcher.try_find_published_matches(&tokens).unwrap();
        let relevant = matches
            .into_iter()
            .filter(|hit| alternatives.contains(&hit.pattern.as_str()))
            .collect::<Vec<_>>();
        let expected = Match {
            witnesses: Box::default(),
            pattern: (*name).into(),
            start: span.start,
            end: span.end,
            captures: Box::default(),
            graph_bindings: Box::default(),
            interpretations: Box::default(),
            lexical: None,
        };
        assert_eq!(relevant, [expected], "{words:?}");
    }
}

#[test]
fn finite_predicates_and_negative_context_restore_source_semantics() {
    use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};

    fn token(values: &[(TokenAttributeIndex, &str)]) -> TokenInfo {
        let mut token = TokenInfo::default();
        for (attribute, value) in values {
            token.set(*attribute, (*value).into());
        }
        token
    }

    let matcher = compile_fixture().matcher;
    let matched = |name: &str, tokens: &[TokenInfo]| {
        matcher
            .find_matches(tokens)
            .iter()
            .any(|matched| matched.pattern == name)
    };

    assert!(matched(
        "ある",
        &[token(&[
            (TokenAttributeIndex::Lemma, "ある"),
            (TokenAttributeIndex::Orth, "あん"),
        ])]
    ));
    assert!(!matched(
        "ある",
        &[token(&[
            (TokenAttributeIndex::Lemma, "ある"),
            (TokenAttributeIndex::Orth, "あろう"),
        ])]
    ));
    assert!(!matched(
        "なる",
        &[token(&[
            (TokenAttributeIndex::Lemma, "なる"),
            (TokenAttributeIndex::Orth, "なろう"),
        ])]
    ));

    let sou_da = |cform: Option<&str>| {
        let mut previous = vec![
            (TokenAttributeIndex::Orth, "する"),
            (TokenAttributeIndex::Lemma, "為る"),
        ];
        if let Some(cform) = cform {
            previous.push((TokenAttributeIndex::CForm, cform));
        }
        vec![
            token(&previous),
            token(&[(TokenAttributeIndex::Orth, "そう")]),
            token(&[
                (TokenAttributeIndex::Orth, "だ"),
                (TokenAttributeIndex::Lemma, "だ"),
            ]),
        ]
    };
    assert!(matched("そうだ", &sou_da(Some("終止形-一般"))));
    assert!(!matched("そうだ", &sou_da(Some("連用形-一般"))));
    assert!(matched("そうだ", &sou_da(None)));
}

#[test]
fn sou_da_matches_the_pinned_negative_previous_token_semantics() {
    use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};

    fn token(values: &[(TokenAttributeIndex, &str)]) -> TokenInfo {
        let mut token = TokenInfo::default();
        for (attribute, value) in values {
            token.set(*attribute, (*value).into());
        }
        token
    }

    let matcher = compile_fixture().matcher;
    let matched = |tokens: &[TokenInfo]| {
        matcher
            .find_matches(tokens)
            .iter()
            .any(|matched| matched.pattern == "そうだ")
    };
    let suffix = || {
        [
            token(&[(TokenAttributeIndex::Orth, "そう")]),
            token(&[
                (TokenAttributeIndex::Orth, "だ"),
                (TokenAttributeIndex::Lemma, "だ"),
            ]),
        ]
    };
    let with_previous = |cform: Option<&str>| {
        let mut previous = token(&[(TokenAttributeIndex::Orth, "する")]);
        if let Some(cform) = cform {
            previous.set(TokenAttributeIndex::CForm, cform.into());
        }
        let [sou, da] = suffix();
        vec![previous, sou, da]
    };

    assert!(matched(&suffix()));
    assert!(matched(&with_previous(None)));
    assert!(matched(&with_previous(Some("終止形-一般"))));
    assert!(!matched(&with_previous(Some("連用形-一般"))));
}

#[test]
fn catalog_contains_only_research_patterns() {
    let output = compile_fixture();
    assert_eq!(output.matcher.patterns().len(), RESEARCH_DEFINITION_COUNT);
    assert!(
        output
            .matcher
            .patterns()
            .keys()
            .all(|name| !name.starts_with('_'))
    );
}

#[test]
fn catalog_schema_rejects_invalid_metadata_entries() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../patterns/discourse/sentence-final-experimental.lx"),
    )
    .expect("catalog is readable");

    let mutations = [
        (
            "status: \"experimental\"",
            "status: \"draft\"",
            "not one of",
        ),
        ("role: \"research\"", "role: \"helper\"", "not one of"),
        ("layer: \"S2\"", "layer: 2", "declared `string`"),
        (
            "pattern examples: list required",
            "pattern examples: string required",
            "declared `string`",
        ),
        (
            "pattern research_classes: list required",
            "pattern research_classes: string required",
            "declared `string`",
        ),
    ];

    for (from, to, expected) in mutations {
        let mutated = source.replacen(from, to, 1);
        assert_ne!(mutated, source, "the `{from}` mutation applied");
        let error = match compile_catalog(
            PatternSource::named("sf-experimental.lx", &mutated),
            CompileLimits::default(),
        ) {
            Ok(_) => panic!("the schema must reject `{to}`"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains(expected),
            "`{to}` must be rejected with `{expected}`; got {error}"
        );
    }

    let without_category = source.replacen("category: \"S1a 相\"\n", "", 1);
    assert_ne!(without_category, source, "the deletion applied");
    let error = match compile_catalog(
        PatternSource::named("sf-experimental.lx", &without_category),
        CompileLimits::default(),
    ) {
        Ok(_) => panic!("a missing required key must be rejected"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("requires `category`"), "{error}");

    let without_research_classes = source.replacen("research_classes: [\"S3A\"]\n", "", 1);
    assert_ne!(
        without_research_classes, source,
        "the research-class deletion applied"
    );
    let error = match compile_catalog(
        PatternSource::named("sf-experimental.lx", &without_research_classes),
        CompileLimits::default(),
    ) {
        Ok(_) => panic!("a research pattern without research_classes must be rejected"),
        Err(error) => error,
    };
    assert!(
        error.to_string().contains("requires `research_classes`"),
        "{error}"
    );
}

#[test]
fn research_metadata_and_approximations_are_explicit() {
    use std::collections::BTreeSet;

    let output = compile_fixture();
    let mut approximated = BTreeSet::new();
    for (name, pattern) in output.matcher.patterns() {
        if pattern.metadata.contains_key("approximation") {
            approximated.insert(name.as_str());
        }
    }

    assert_eq!(
        approximated,
        APPROXIMATED_DEFINITIONS.iter().copied().collect()
    );
    for name in [
        "と思われる",
        "ずにはおかない",
        "というのである",
        "と言われる",
    ] {
        assert_eq!(output.matcher.patterns()[name].metadata["layer"], "S2");
    }
    assert_eq!(
        output.matcher.patterns()["に他ならない"].metadata["layer"],
        "S1"
    );
}

#[test]
fn research_classes_cover_the_sentence_final_taxonomy() {
    let output = compile_fixture();

    for (name, pattern) in output.matcher.patterns() {
        let classes = pattern
            .metadata
            .get("research_classes")
            .and_then(serde_json::Value::as_array)
            .unwrap_or_else(|| panic!("{name} must declare a non-empty research_classes list"));
        assert!(
            !classes.is_empty(),
            "{name} must declare at least one sentence-final research class"
        );
    }

    let expected = [
        ("に違いない", &["S2A"][..]),
        ("と信じる", &["S2B"][..]),
        ("と考える", &["S2B"][..]),
        ("意図する", &["S2B"][..]),
        ("と判断できる", &["S2B"][..]),
        ("ことがわかる", &["S2B"][..]),
        ("だろう", &["S2C"][..]),
        ("かもしれない", &["S2D"][..]),
        ("なければならない", &["S2E", "S3C"][..]),
        ("のだ", &["S2F", "S3E"][..]),
        ("そうだ", &["S2G"][..]),
        ("たい", &["S2I"][..]),
        ("ことが多い", &["S1C"][..]),
        ("指す", &["S1D"][..]),
        ("ている", &["S3A"][..]),
        ("される", &["S3B"][..]),
        ("重要だ", &["S3C"][..]),
        ("ことになる", &["S3D"][..]),
        ("のである", &["S2F", "S3E"][..]),
        ("ということだ", &["S3F"][..]),
    ];
    for (name, classes) in expected {
        assert_eq!(
            output.matcher.patterns()[name].metadata["research_classes"],
            serde_json::json!(classes),
            "{name} must retain its pinned sentence-final classification"
        );
    }
}

#[test]
fn mono_dearu_excludes_the_conjectural_aro_u_form() {
    let matcher = compile_fixture().matcher;
    let matched = |tokens: &[lingrep_core::token_match::TokenInfo]| {
        matcher
            .find_matches(tokens)
            .iter()
            .any(|found| found.pattern == "ものである")
    };

    let declarative = [
        attributed("もの", "物"),
        attributed("で", "だ"),
        attributed("ある", "有る"),
    ];
    assert!(
        matched(&declarative),
        "the declarative form must remain covered"
    );

    let conjectural = [
        attributed("もの", "物"),
        attributed("で", "だ"),
        attributed("あろう", "有る"),
    ];
    assert!(
        !matched(&conjectural),
        "ものであろう belongs to the separate S2C であろう expression"
    );
}

fn attributed(orth: &str, lemma: &str) -> lingrep_core::token_match::TokenInfo {
    use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};
    let mut token = TokenInfo::default();
    token.set(TokenAttributeIndex::Orth, orth.into());
    token.set(TokenAttributeIndex::Lemma, lemma.into());
    token
}

fn published(tokens: &[lingrep_core::token_match::TokenInfo]) -> Vec<String> {
    compile_fixture()
        .matcher
        .try_find_published_matches(tokens)
        .expect("the declared anchor resolves")
        .iter()
        .map(|found| found.pattern.to_string())
        .collect()
}

#[test]
fn a_negated_teiru_is_not_published_but_a_bare_one_is() {
    let negated = [
        attributed("行っ", "行く"),
        attributed("て", "て"),
        attributed("い", "居る"),
        attributed("ない", "ない"),
    ];
    assert!(
        !published(&negated).iter().any(|name| name == "ている"),
        "a negated progressive must not publish as 相: {:?}",
        published(&negated)
    );

    let bare = [
        attributed("行っ", "行く"),
        attributed("て", "て"),
        attributed("い", "居る"),
    ];
    assert!(
        published(&bare).iter().any(|name| name == "ている"),
        "a bare progressive still publishes: {:?}",
        published(&bare)
    );
}

#[test]
fn the_negation_operand_reads_lemma_and_is_not_nai() {
    let inflected = [
        attributed("行っ", "行く"),
        attributed("て", "て"),
        attributed("い", "居る"),
        attributed("なかっ", "ない"),
    ];
    assert!(
        !published(&inflected).iter().any(|name| name == "ている"),
        "an inflected negation is still a negation: {:?}",
        published(&inflected)
    );

    let outside = [
        attributed("行っ", "行く"),
        attributed("て", "て"),
        attributed("い", "居る"),
        attributed("ねえ", "ねえ"),
    ];
    assert!(
        published(&outside).iter().any(|name| name == "ている"),
        "`ねえ` is outside the `NEG` set: {:?}",
        published(&outside)
    );
}

#[test]
fn a_passive_before_an_aspect_is_dropped_and_the_aspect_is_kept() {
    let consumed = [
        attributed("さ", "為る"),
        attributed("れ", "れる"),
        attributed("て", "て"),
        attributed("い", "居る"),
    ];
    let names = published(&consumed);
    assert!(
        names.iter().any(|name| name == "ている"),
        "the aspect survives: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name == "される"),
        "and the passive it consumed does not: {names:?}"
    );

    let alone = [attributed("さ", "為る"), attributed("れ", "れる")];
    assert!(
        published(&alone).iter().any(|name| name == "される"),
        "an unconsumed passive still publishes: {:?}",
        published(&alone)
    );
}

#[test]
fn bare_s0_publishes_only_when_exempt_from_upper_layer_requirement() {
    let bare = [
        attributed("問題", "問題"),
        attributed("が", "が"),
        attributed("ある", "ある"),
    ];
    assert!(
        !published(&bare).iter().any(|name| name == "ある"),
        "a conditional S0 alone in its sentence is not published: {:?}",
        published(&bare)
    );

    let supported = [
        attributed("問題", "問題"),
        attributed("が", "が"),
        attributed("ある", "ある"),
        attributed("よう", "よう"),
        attributed("だ", "だ"),
    ];
    let names = published(&supported);
    assert!(
        names.iter().any(|name| name == "よう"),
        "the upper-layer record the S0 depends on: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "ある"),
        "and the S0 it licenses: {names:?}"
    );

    let always = [attributed("問題", "問題"), attributed("だ", "だ")];
    assert!(
        published(&always).iter().any(|name| name == "だ"),
        "`だ` is outside `%s0_conditional` and is never selected: {:?}",
        published(&always)
    );
}

fn based(orth: &str, lemma: &str, orthbase: &str) -> lingrep_core::token_match::TokenInfo {
    use lingrep_core::token_match::TokenAttributeIndex;
    let mut token = attributed(orth, lemma);
    token.set(TokenAttributeIndex::OrthBase, orthbase.into());
    token
}

#[test]
fn the_potential_and_the_plain_verb_are_told_apart_by_orthbase() {
    let potential = [
        based("努力", "努力", "努力"),
        based("の", "の", "の"),
        based("結果", "結果", "結果"),
        based("と", "と", "と"),
        based("言える", "言う", "言える"),
    ];
    assert_eq!(
        published(&potential),
        vec!["と言える"],
        "the potential publishes as と言える and not as という"
    );

    let kana = [
        based("特徴", "特徴", "特徴"),
        based("で", "だ", "だ"),
        based("ある", "有る", "ある"),
        based("と", "と", "と"),
        based("も", "も", "も"),
        based("いえる", "言う", "いえる"),
    ];
    assert!(
        published(&kana).iter().any(|name| name == "ともいえる"),
        "the kana potential publishes as ともいえる: {:?}",
        published(&kana)
    );

    let plain = [
        based("そう", "そう", "そう"),
        based("だ", "だ", "だ"),
        based("と", "と", "と"),
        based("いう", "言う", "いう"),
    ];
    let names = published(&plain);
    assert!(
        names.iter().any(|name| name == "という"),
        "the plain verb still publishes as という: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name == "と言える"),
        "and never as the potential: {names:?}"
    );
}

#[test]
fn no_iu_pattern_admits_the_potential_and_all_admit_both_spellings() {
    let no_de_aru = [
        based("圧倒", "圧倒", "圧倒"),
        based("さ", "為る", "する"),
        based("れ", "れる", "れる"),
        based("て", "て", "て"),
        based("しまう", "仕舞う", "しまう"),
        based("と", "と", "と"),
        based("言える", "言う", "言える"),
        based("の", "の", "の"),
        based("で", "だ", "だ"),
        based("ある", "有る", "ある"),
    ];
    let names = published(&no_de_aru);
    assert!(
        !names.iter().any(|name| name == "というのである"),
        "a potential before のである is not というのである: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "と言える"),
        "it is と言える: {names:?}"
    );

    let koto_da = [
        based("重要", "重要", "重要"),
        based("だ", "だ", "だ"),
        based("と", "と", "と"),
        based("言える", "言う", "言える"),
        based("こと", "事", "こと"),
        based("だ", "だ", "だ"),
    ];
    assert!(
        !published(&koto_da)
            .iter()
            .any(|name| name == "ということだ"),
        "a potential before ことだ is not ということだ: {:?}",
        published(&koto_da)
    );

    let kana_gatai = [
        based("十分", "十分", "十分"),
        based("で", "だ", "だ"),
        based("ある", "有る", "ある"),
        based("と", "と", "と"),
        based("は", "は", "は"),
        based("いい", "言う", "いう"),
        based("がたい", "難い", "がたい"),
    ];
    assert!(
        published(&kana_gatai)
            .iter()
            .any(|name| name == "とは言い難い"),
        "the kana spelling is a catalog example and must still match: {:?}",
        published(&kana_gatai)
    );

    let iwareru = [
        based("攻撃", "攻撃", "攻撃"),
        based("目標", "目標", "目標"),
        based("と", "と", "と"),
        based("なっ", "成る", "なる"),
        based("た", "た", "た"),
        based("と", "と", "と"),
        based("言わ", "言う", "言う"),
        based("れる", "れる", "れる"),
    ];
    assert!(
        published(&iwareru).iter().any(|name| name == "と言われる"),
        "an inflected 言わ still matches と言われる: {:?}",
        published(&iwareru)
    );
}
