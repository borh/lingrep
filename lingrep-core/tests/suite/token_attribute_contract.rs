use lingrep_core::testing::campaign_sentences::published_attribute_index;
use lingrep_core::testing::helpers::compile_test_pattern;
use lingrep_core::token_match::{AttributeKey, TokenAttributeIndex, TokenInfo};

/// `(variant, physical name, canonical V1 key)` for every storage slot.
const NAMES: [(TokenAttributeIndex, &str, &str); 33] = [
    (TokenAttributeIndex::Pos1, "pos1", "unidic.pos1"),
    (TokenAttributeIndex::Pos2, "pos2", "unidic.pos2"),
    (TokenAttributeIndex::Pos3, "pos3", "unidic.pos3"),
    (TokenAttributeIndex::Pos4, "pos4", "unidic.pos4"),
    (TokenAttributeIndex::CType, "ctype", "unidic.ctype"),
    (TokenAttributeIndex::CForm, "cform", "unidic.cform"),
    (TokenAttributeIndex::LForm, "lform", "unidic.lform"),
    (TokenAttributeIndex::Lemma, "lemma", "lemma"),
    (TokenAttributeIndex::Orth, "orth", "text"),
    (TokenAttributeIndex::Pron, "pron", "unidic.pron"),
    (TokenAttributeIndex::OrthBase, "orthbase", "unidic.orthbase"),
    (TokenAttributeIndex::PronBase, "pronbase", "unidic.pronbase"),
    (TokenAttributeIndex::Goshu, "goshu", "unidic.goshu"),
    (TokenAttributeIndex::IType, "itype", "unidic.itype"),
    (TokenAttributeIndex::IForm, "iform", "unidic.iform"),
    (TokenAttributeIndex::FType, "ftype", "unidic.ftype"),
    (TokenAttributeIndex::FForm, "fform", "unidic.fform"),
    (TokenAttributeIndex::IConType, "icontype", "unidic.icontype"),
    (TokenAttributeIndex::FConType, "fcontype", "unidic.fcontype"),
    (TokenAttributeIndex::Type, "type", "unidic.type"),
    (TokenAttributeIndex::Kana, "kana", "unidic.kana"),
    (TokenAttributeIndex::KanaBase, "kanabase", "unidic.kanabase"),
    (TokenAttributeIndex::Form, "form", "unidic.form"),
    (TokenAttributeIndex::FormBase, "formbase", "unidic.formbase"),
    (TokenAttributeIndex::AType, "atype", "unidic.atype"),
    (TokenAttributeIndex::AConType, "acontype", "unidic.acontype"),
    (TokenAttributeIndex::AModType, "amodtype", "unidic.amodtype"),
    (TokenAttributeIndex::Pos, "pos", "upos"),
    (TokenAttributeIndex::Tag, "tag", "xpos"),
    (TokenAttributeIndex::Norm, "norm", "norm"),
    (TokenAttributeIndex::Surface, "surface", "surface"),
    (TokenAttributeIndex::LexType, "lextype", "unidic.lextype"),
    (TokenAttributeIndex::LemmaId, "lemmaid", "unidic.lemmaid"),
];

#[test]
fn every_slot_maps_to_one_physical_name_and_one_canonical_key_and_back() {
    assert_eq!(
        NAMES.map(|(attribute, _, _)| attribute),
        TokenAttributeIndex::ALL
    );
    assert_eq!(TokenAttributeIndex::from_usize(NAMES.len()), None);
    for (index, (attribute, physical, canonical)) in NAMES.into_iter().enumerate() {
        let key = AttributeKey::new(canonical).expect("canonical key");
        assert_eq!(TokenAttributeIndex::from_usize(index), Some(attribute));
        assert_eq!(attribute.pattern_key(), physical);
        assert_eq!(AttributeKey::from(attribute), key);
        assert_eq!(
            TokenAttributeIndex::from_attribute_key(&key),
            Some(attribute),
            "{canonical}"
        );
        assert_eq!(published_attribute_index(canonical), Some(attribute));
        assert_eq!(published_attribute_index(physical), Some(attribute));
    }
}

#[test]
fn keys_outside_the_vibrato_layout_resolve_to_no_slot() {
    for key in [
        "sudachi.pos1",
        "spacy.morph.reading",
        "feat.Number",
        "dep.rel",
        "unidic.goshu1",
    ] {
        let key = AttributeKey::new(key).expect("valid key");
        assert_eq!(TokenAttributeIndex::from_attribute_key(&key), None, "{key}");
    }
}

#[test]
fn unidic_prefixed_physical_names_of_portable_slots_resolve_to_no_slot() {
    for (_, physical, canonical) in NAMES {
        let alias = format!("unidic.{physical}");
        if alias != canonical {
            let key = AttributeKey::new(&alias).expect("valid key");
            assert_eq!(
                TokenAttributeIndex::from_attribute_key(&key),
                None,
                "{alias}"
            );
        }
    }
}

#[test]
fn a_unidic_prefixed_portable_slot_name_matches_no_token() {
    let token = TokenInfo::default().with_orth("猫").with_pos("NOUN");
    let tokens = [token];
    for (pattern, expected) in [
        ("[text=猫]", 1),
        ("[upos=NOUN]", 1),
        ("[unidic.orth=猫]", 0),
        ("[unidic.pos=NOUN]", 0),
    ] {
        let matches = compile_test_pattern(pattern).find_matches(&tokens);
        assert_eq!(matches.len(), expected, "{pattern}");
    }
}
