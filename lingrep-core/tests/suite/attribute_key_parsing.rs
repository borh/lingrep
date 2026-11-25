use lingrep_core::token_match::AttributeKey;

#[test]
fn v8_attribute_keys_accept_only_canonical_namespaces() {
    for key in [
        "text",
        "lemma",
        "norm",
        "upos",
        "xpos",
        "feat.Number",
        "feat.Gender[psor]",
        "unidic.pos1",
        "spacy.morph.reading",
    ] {
        assert_eq!(AttributeKey::new(key).unwrap().as_str(), key);
    }
}

#[test]
fn v8_attribute_keys_reject_aliases_case_drift_and_malformed_paths() {
    for key in [
        "",
        "orth",
        "form",
        "pos",
        "tag",
        "ORTH",
        "Feat.Number",
        "feat.number",
        "feat.Gender[PSOR]",
        "unidic.orth_base",
        "unidic..form",
        "Unidic.form",
        "provider",
    ] {
        assert!(AttributeKey::new(key).is_err(), "accepted {key:?}");
    }
}
