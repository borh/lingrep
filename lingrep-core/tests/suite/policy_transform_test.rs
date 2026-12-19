#![allow(clippy::panic)]
//! End-to-end tests for record transforms, key projection, and tag emission.

use compact_str::CompactString;
use lingrep_core::fsm::{
    CatalogPolicy, CompileLimits, PatternSource, PolicyStats, ProgramStats, ProjectedKeyField,
    PublishedRecord, apply_policy_records, compile_catalog,
};
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfoTrait};

#[derive(Clone)]
struct Token(Vec<(TokenAttributeIndex, CompactString)>);

impl TokenInfoTrait for Token {
    fn get(&self, index: TokenAttributeIndex) -> Option<&CompactString> {
        self.0
            .iter()
            .find(|(candidate, _)| *candidate == index)
            .map(|(_, value)| value)
    }
}

fn token(surface: &str, lemma: &str, pos: &str, cform: &str) -> Token {
    Token(vec![
        (TokenAttributeIndex::Orth, CompactString::new(surface)),
        (TokenAttributeIndex::Lemma, CompactString::new(lemma)),
        (TokenAttributeIndex::Pos, CompactString::new(pos)),
        (TokenAttributeIndex::CForm, CompactString::new(cform)),
    ])
}

fn publish(source: &str, tokens: &[Token]) -> (Vec<PublishedRecord>, PolicyStats) {
    let output = compile_catalog(
        PatternSource::named("<test>", source),
        CompileLimits::default(),
    )
    .expect("the catalog compiles");
    let policy: &CatalogPolicy = output.matcher.catalog_policy();
    let matches = output.matcher.find_matches(tokens);
    let mut stats = PolicyStats::default();
    let anchors = output.matcher.anchor_positions(tokens);
    let mut program = ProgramStats::for_program(policy.program());
    let records = apply_policy_records(
        policy,
        &matches,
        tokens,
        &anchors,
        &mut stats,
        &mut program,
        None,
    )
    .expect("the positions come from this catalog's own compilation");
    (records, stats)
}

fn whole_sentence(policy_lines: &str) -> String {
    format!("{policy_lines}pattern unit := ^ []+ $.\n")
}

fn unit(source: &str, tokens: &[Token]) -> Option<String> {
    let (records, _) = publish(source, tokens);
    let [record] = records.as_slice() else {
        panic!(
            "expected exactly one published record, got {}",
            records.len()
        );
    };
    record.unit.clone()
}

const DROP_TRAILING: &str = r#""[upos in {AUX, ADP}]""#;
const DROP_LEADING: &str = r#""[upos in {CCONJ, ADP, SCONJ, PART}]""#;
const KEEP_VOICE_OR_SURU: &str = r#""[lemma in {れる, られる, 為る}]""#;
const STOP_AT_SCONJ: &str = r#""[upos=SCONJ]""#;
const SURU_TABLE: &str = r#"{為る: "する"}"#;

#[test]
fn p1_row1_drops_the_trailing_auxiliary() {
    let tokens = [
        token("飛び立つ", "飛び立つ", "VERB", "終止形-一般"),
        token("でしょう", "です", "AUX", "意志推量形"),
    ];
    let source = whole_sentence(&format!(
        "  transform: [{{op: \"drop_edge\", edge: \"trailing\", drop: {DROP_TRAILING}}}, {{op: \"join\"}}]\n"
    ));
    assert_eq!(unit(&source, &tokens).as_deref(), Some("飛び立つ"));
}

#[test]
fn p1_row2_keeps_the_voice_auxiliary_the_drop_rule_would_have_taken() {
    let tokens = [
        token("考え", "考える", "VERB", "未然形-一般"),
        token("られ", "られる", "AUX", "連用形-一般"),
        token("ませ", "ます", "AUX", "未然形-一般"),
        token("ん", "ず", "AUX", "終止形-撥音便"),
        token("でし", "です", "AUX", "連用形-一般"),
        token("た", "た", "AUX", "終止形-一般"),
    ];
    let source = whole_sentence(&format!(
        "  transform: [{{op: \"drop_edge\", edge: \"trailing\", drop: {DROP_TRAILING}, keep: \
         {KEEP_VOICE_OR_SURU}}}, {{op: \"substitute\", component: \"last\", attr: \"lemma\", table: \
         {SURU_TABLE}}}, {{op: \"join\"}}]\n"
    ));
    assert_eq!(unit(&source, &tokens).as_deref(), Some("考えられる"));
}

#[test]
fn p1_row3_drops_a_trailing_particle_and_copula() {
    let tokens = [
        token("扱う", "扱う", "VERB", "終止形-一般"),
        token("か", "か", "ADP", "*"),
        token("です", "です", "AUX", "終止形-一般"),
    ];
    let source = whole_sentence(&format!(
        "  transform: [{{op: \"drop_edge\", edge: \"trailing\", drop: {DROP_TRAILING}}}, {{op: \"join\"}}]\n"
    ));
    assert_eq!(unit(&source, &tokens).as_deref(), Some("扱う"));
}

#[test]
fn p1_row4_substitutes_the_light_verb_rather_than_inserting_one() {
    let tokens = [
        token("突入", "突入", "VERB", "*"),
        token("し", "為る", "AUX", "連用形-一般"),
        token("ちゃう", "ちゃう", "AUX", "終止形-一般"),
    ];
    let source = whole_sentence(&format!(
        "  transform: [{{op: \"drop_edge\", edge: \"trailing\", drop: {DROP_TRAILING}, keep: \
         {KEEP_VOICE_OR_SURU}}}, {{op: \"substitute\", component: \"last\", attr: \"lemma\", table: \
         {SURU_TABLE}}}, {{op: \"join\"}}]\n"
    ));
    assert_eq!(unit(&source, &tokens).as_deref(), Some("突入する"));
}

#[test]
fn p1_row5_runs_all_three_span_operations_in_declaration_order() {
    let tokens = [
        token("で", "で", "CCONJ", "*"),
        token("囲ん", "囲む", "VERB", "連用形-撥音便"),
        token("で", "て", "SCONJ", "*"),
        token("ある", "有る", "VERB", "終止形-一般"),
    ];
    let source = whole_sentence(&format!(
        "  transform: [{{op: \"drop_edge\", edge: \"leading\", drop: {DROP_LEADING}}}, {{op: \
         \"truncate_before\", stop: {STOP_AT_SCONJ}}}, {{op: \"substitute\", component: \"last\", attr: \
         \"lemma\", table: {SURU_TABLE}}}, {{op: \"join\"}}]\n"
    ));
    assert_eq!(unit(&source, &tokens).as_deref(), Some("囲む"));
}

#[test]
fn p1_row6_truncates_without_any_edge_drop() {
    let tokens = [
        token("たら", "たり-断定", "AUX", "未然形-一般"),
        token("しめ", "しめる", "AUX", "連用形-一般"),
        token("て", "て", "SCONJ", "*"),
        token("いる", "居る", "VERB", "終止形-一般"),
    ];
    let source = whole_sentence(&format!(
        "  transform: [{{op: \"truncate_before\", stop: {STOP_AT_SCONJ}}}, {{op: \"substitute\", \
         component: \"last\", attr: \"lemma\", table: {SURU_TABLE}}}, {{op: \"join\"}}]\n"
    ));
    assert_eq!(unit(&source, &tokens).as_deref(), Some("たらしめる"));
}

#[test]
fn a_guard_sees_the_span_earlier_operations_left_not_the_raw_one() {
    let tokens = [
        token("です", "です", "AUX", "終止形-一般"),
        token("読む", "読む", "VERB", "終止形-一般"),
        token("本", "本", "NOUN", "*"),
    ];
    let source = whole_sentence(
        "  transform: [{op: \"drop_edge\", edge: \"leading\", drop: \"[upos=AUX]\"}, {op: \
         \"truncate_before\", stop: \"[upos=AUX]\"}, {op: \"join\"}]\n",
    );
    assert_eq!(unit(&source, &tokens).as_deref(), Some("読む本"));
}

#[test]
fn the_same_operation_may_appear_twice_and_each_entry_runs_once() {
    let tokens = [
        token("読む", "読む", "VERB", "終止形-一般"),
        token("か", "か", "ADP", "*"),
        token("です", "です", "AUX", "終止形-一般"),
        token("ね", "ね", "ADP", "*"),
    ];
    let single = r#""[upos=ADP]""#;
    let source = whole_sentence(&format!(
        "  transform: [{{op: \"drop_edge\", edge: \"trailing\", drop: {single}}}, {{op: \"drop_edge\", edge: \
         \"trailing\", drop: {single}}}, {{op: \"join\"}}]\n"
    ));
    assert_eq!(unit(&source, &tokens).as_deref(), Some("読むかです"));
}

#[test]
fn a_span_with_no_stop_token_is_left_alone_by_truncate() {
    let tokens = [
        token("読む", "読む", "VERB", "終止形-一般"),
        token("本", "本", "NOUN", "*"),
    ];
    let source = whole_sentence(&format!(
        "  transform: [{{op: \"truncate_before\", stop: {STOP_AT_SCONJ}}}, {{op: \"join\"}}]\n"
    ));
    assert_eq!(unit(&source, &tokens).as_deref(), Some("読む本"));
}

#[test]
fn a_substitution_over_an_absent_attribute_leaves_the_token_written_as_it_is() {
    let tokens = [Token(vec![
        (TokenAttributeIndex::Orth, CompactString::new("々")),
        (TokenAttributeIndex::Pos, CompactString::new("NOUN")),
    ])];
    let source = whole_sentence(
        "  transform: [{op: \"substitute\", component: \"last\", attr: \"lemma\"}, {op: \"join\"}]\n",
    );
    assert_eq!(unit(&source, &tokens).as_deref(), Some("々"));
}

#[test]
fn a_value_absent_from_the_table_passes_through_as_the_attribute_read_it() {
    let tokens = [token("囲ん", "囲む", "VERB", "連用形-撥音便")];
    let source = whole_sentence(&format!(
        "  transform: [{{op: \"substitute\", component: \"first\", attr: \"lemma\", table: {SURU_TABLE}}}, \
         {{op: \"join\"}}]\n"
    ));
    assert_eq!(unit(&source, &tokens).as_deref(), Some("囲む"));
}

#[test]
fn an_override_whose_token_a_later_drop_removed_does_not_survive_into_the_unit() {
    let tokens = [
        token("読む", "読む", "VERB", "終止形-一般"),
        token("です", "です", "AUX", "終止形-一般"),
    ];
    let source = whole_sentence(
        "  transform: [{op: \"substitute\", component: \"last\", attr: \"lemma\"}, {op: \"drop_edge\", edge: \
         \"trailing\", drop: \"[upos=AUX]\"}, {op: \"join\"}]\n",
    );
    let (records, _) = publish(&source, &tokens);
    let [record] = records.as_slice() else {
        panic!("one record");
    };
    assert_eq!(record.unit.as_deref(), Some("読む"));
    assert!(
        record.overrides.is_empty(),
        "the override on the dropped token should be gone, not retargeted: {:?}",
        record.overrides
    );
}

#[test]
fn a_transform_leaves_the_raw_match_untouched_so_ordering_cannot_move() {
    let tokens = [
        token("読む", "読む", "VERB", "終止形-一般"),
        token("です", "です", "AUX", "終止形-一般"),
    ];
    let source = whole_sentence(
        "  transform: [{op: \"drop_edge\", edge: \"trailing\", drop: \"[upos=AUX]\"}, {op: \"join\"}]\n",
    );
    let (records, _) = publish(&source, &tokens);
    let [record] = records.as_slice() else {
        panic!("one record");
    };
    assert_eq!((record.raw.start, record.raw.end), (0, 2));
    assert_eq!((record.start, record.end), (0, 1));
    assert_eq!(record.raw.pattern.as_str(), "unit");
}

#[test]
fn a_key_projects_off_the_captures_that_survived_the_span_rewrite() {
    let tokens = [
        token("実験", "実験", "NOUN", "*"),
        token("を", "を", "ADP", "*"),
        token("行っ", "行う", "VERB", "連用形-促音便"),
        token("た", "た", "AUX", "終止形-一般"),
    ];
    let source = "key: [$noun.lemma, $verb.lemma]\ntransform: [{op: \"drop_edge\", edge: \"trailing\", drop: \"[upos=AUX]\"}, {op: \"join\"}]\npattern collocation := ^ (?<noun> [upos=NOUN]) [upos=ADP] (?<verb> [upos=VERB]) [upos=AUX] $.\n";
    let (records, stats) = publish(source, &tokens);
    let [record] = records.as_slice() else {
        panic!("one record");
    };
    assert_eq!(
        record.key,
        Some(vec![
            ProjectedKeyField {
                name: "$noun.lemma".into(),
                value: "実験".to_owned(),
            },
            ProjectedKeyField {
                name: "$verb.lemma".into(),
                value: "行う".to_owned(),
            },
        ])
    );
    assert_eq!(record.unit.as_deref(), Some("実験を行っ"));
    assert_eq!(stats.records_unkeyed, 0);
}

#[test]
fn a_key_naming_a_capture_the_span_rewrite_dropped_unkeys_the_record() {
    let tokens = [
        token("読む", "読む", "VERB", "終止形-一般"),
        token("です", "です", "AUX", "終止形-一般"),
    ];
    let source = "key: [$tail.lemma]\ntransform: [{op: \"drop_edge\", edge: \"trailing\", drop: \"[upos=AUX]\"}]\npattern p := ^ [upos=VERB] (?<tail> [upos=AUX]) $.\n";
    let (records, stats) = publish(source, &tokens);
    let [record] = records.as_slice() else {
        panic!("one record");
    };
    assert_eq!(record.key, None);
    assert!(record.components.is_empty());
    assert_eq!(stats.records_unkeyed, 1);
    assert_eq!(stats.captures_dropped, 1);
}

#[test]
fn a_key_projecting_an_attribute_the_token_does_not_carry_unkeys_the_record() {
    let tokens = [Token(vec![
        (TokenAttributeIndex::Orth, CompactString::new("々")),
        (TokenAttributeIndex::Pos, CompactString::new("NOUN")),
    ])];
    let source = "key: [$only.lemma]\npattern p := ^ (?<only> [upos=NOUN]) $.\n";
    let (records, stats) = publish(source, &tokens);
    let [record] = records.as_slice() else {
        panic!("one record");
    };
    assert_eq!(record.key, None);
    assert_eq!(stats.records_unkeyed, 1);
}

#[test]
fn tag_form_a_puts_the_same_value_on_every_record() {
    let tokens = [token("読む", "読む", "VERB", "終止形-一般")];
    let source = whole_sentence("  tags: {source: \"natsume\"}\n");
    let (records, _) = publish(&source, &tokens);
    assert_eq!(
        records[0].tags,
        vec![(CompactString::new("source"), "natsume".to_owned())]
    );
}

#[test]
fn tag_form_b_reports_which_capture_participated() {
    let tokens = [
        token("読ま", "読む", "VERB", "未然形-一般"),
        token("れる", "れる", "AUX", "終止形-一般"),
    ];
    let source = "tags: {voice: {passive: \"passive\", plain: \"active\"}}\npattern p := ^ [upos=VERB] ((?<passive> [lemma=れる]) | (?<plain> [lemma=た])) $.\n";
    let (records, _) = publish(source, &tokens);
    assert_eq!(
        records[0].tags,
        vec![(CompactString::new("voice"), "passive".to_owned())]
    );
}

#[test]
fn tag_form_b_omits_the_tag_when_no_named_capture_participated() {
    let tokens = [token("読む", "読む", "VERB", "終止形-一般")];
    let source = "tags: {voice: {passive: \"passive\"}}\npattern p := ^ [upos=VERB] $.\n";
    let (records, _) = publish(source, &tokens);
    assert!(records[0].tags.is_empty());
}

#[test]
fn tag_form_b_omits_the_tag_when_several_named_captures_participated() {
    let tokens = [
        token("読ま", "読む", "VERB", "未然形-一般"),
        token("れる", "れる", "AUX", "終止形-一般"),
    ];
    let source = "tags: {voice: {verb: \"verbal\", aux: \"auxiliary\"}}\npattern p := ^ (?<verb> [upos=VERB]) (?<aux> [upos=AUX]) $.\n";
    let (records, _) = publish(source, &tokens);
    assert!(
        records[0].tags.is_empty(),
        "two participating captures is ambiguous, not a vote: {:?}",
        records[0].tags
    );
}

#[test]
fn a_second_substitution_on_one_token_replaces_the_first_rather_than_stacking() {
    let tokens = [token("囲ん", "囲む", "VERB", "連用形-撥音便")];
    let source = whole_sentence(
        "  transform: [{op: \"substitute\", component: \"last\", attr: \"lemma\"}, {op: \"substitute\", \
         component: \"last\", attr: \"text\"}, {op: \"join\"}]\n",
    );
    assert_eq!(unit(&source, &tokens).as_deref(), Some("囲ん"));
}

#[test]
fn tag_form_c_projects_an_attribute_off_a_named_capture() {
    let tokens = [
        token("実験", "実験", "NOUN", "*"),
        token("を", "を", "ADP", "*"),
    ];
    let source = "tags: {head_lemma: {$head: \"lemma\"}}\npattern p := ^ (?<head> [upos=NOUN]) [upos=ADP] $.\n";
    let (records, _) = publish(source, &tokens);
    assert_eq!(
        records[0].tags,
        vec![(CompactString::new("head_lemma"), "実験".to_owned())]
    );
}

#[test]
fn tag_form_c_omits_the_tag_when_the_token_lacks_the_attribute() {
    let tokens = [Token(vec![
        (TokenAttributeIndex::Orth, CompactString::new("々")),
        (TokenAttributeIndex::Pos, CompactString::new("NOUN")),
    ])];
    let source =
        "tags: {head_lemma: {$head: \"lemma\"}}\npattern p := ^ (?<head> [upos=NOUN]) $.\n";
    let (records, stats) = publish(source, &tokens);
    assert!(records[0].tags.is_empty());
    assert_eq!(stats.records_unkeyed, 0);
}

#[test]
fn transforms_run_before_relabeling_so_policy_is_looked_up_by_the_own_name() {
    let tokens = [
        token("読む", "読む", "VERB", "終止形-一般"),
        token("です", "です", "AUX", "終止形-一般"),
    ];
    let source = "output_name: \"predicate\"\ntransform: [{op: \"drop_edge\", edge: \"trailing\", drop: \"[upos=AUX]\"}, {op: \"join\"}]\npattern verb_phrase := ^ []+ $.\n";
    let (records, _) = publish(source, &tokens);
    assert_eq!(records[0].name.as_str(), "predicate");
    assert_eq!(records[0].unit.as_deref(), Some("読む"));
}

fn kisoku_ni_motozuku() -> Vec<Token> {
    vec![
        token("規則", "規則", "NOUN", "*"),
        token("に", "に", "ADP", "*"),
        token("基づい", "基づく", "VERB", "連用形-イ音便"),
        token("て", "て", "SCONJ", "*"),
        token("いる", "居る", "AUX", "終止形-一般"),
        token("。", "。", "PUNCT", "*"),
    ]
}

fn mondai_wo_kentou_suru() -> Vec<Token> {
    vec![
        token("問題", "問題", "NOUN", "*"),
        token("を", "を", "ADP", "*"),
        token("検討", "検討", "VERB", "*"),
        token("し", "為る", "AUX", "連用形-一般"),
        token("まし", "ます", "AUX", "連用形-一般"),
        token("た", "た", "AUX", "終止形-一般"),
        token("。", "。", "PUNCT", "*"),
    ]
}

const NPV_SCOPED: &str = r#"key: [$n.lemma, $p.lemma, $vb.span.text]
transform: [
  {op: "truncate_before", scope: "$vb", stop: "[upos=SCONJ]"},
  {op: "drop_edge", scope: "$vb", edge: "trailing", drop: "[upos in {AUX, ADP, PUNCT}]", keep: "[lemma in {れる, られる, 為る}]"},
  {op: "substitute", scope: "$vb", component: "last", attr: "lemma", table: {為る: "する"}},
  {op: "join", scope: "$vb"}
]
pattern npv := ^ (?<n> [upos in {NOUN, PROPN, PRON, NUM}]) (?<p> [upos=ADP]) (?<vb> []+) $.
"#;

const NPV_UNSCOPED: &str = r#"key: [$n.lemma, $p.lemma, $vb.span.text]
transform: [
  {op: "truncate_before", stop: "[upos=SCONJ]"},
  {op: "drop_edge", edge: "trailing", drop: "[upos in {AUX, ADP, PUNCT}]", keep: "[lemma in {れる, られる, 為る}]"},
  {op: "substitute", component: "last", attr: "lemma", table: {為る: "する"}},
  {op: "join"}
]
pattern npv := ^ (?<n> [upos in {NOUN, PROPN, PRON, NUM}]) (?<p> [upos=ADP]) (?<vb> []+) $.
"#;

fn key_values(record: &PublishedRecord) -> Vec<String> {
    record
        .key
        .as_ref()
        .expect("the record is keyed")
        .iter()
        .map(|field| field.value.clone())
        .collect()
}

#[test]
fn a_scoped_transform_rewrites_its_capture_and_leaves_the_key_projectable() {
    for (tokens, expected) in [
        (kisoku_ni_motozuku(), ["規則", "に", "基づく"]),
        (mondai_wo_kentou_suru(), ["問題", "を", "検討する"]),
    ] {
        let (records, stats) = publish(NPV_SCOPED, &tokens);
        let [record] = records.as_slice() else {
            panic!("one record, got {records:?}");
        };
        assert_eq!((record.start, record.end), (0, tokens.len()));
        assert_eq!(record.components.len(), 3);
        assert_eq!(key_values(record), expected);
        assert_eq!(record.unit.as_deref(), Some(expected[2]));
        assert_eq!(stats.records_unkeyed, 0);
        assert_eq!(stats.captures_dropped, 0);
    }
}

#[test]
fn the_unscoped_form_drops_the_captures_its_own_key_requires() {
    let tokens = kisoku_ni_motozuku();
    let (records, stats) = publish(NPV_UNSCOPED, &tokens);
    let [record] = records.as_slice() else {
        panic!("one record, got {records:?}");
    };
    assert_eq!(record.key, None);
    assert_eq!(stats.records_unkeyed, 1);
    assert_eq!(stats.captures_dropped, 1);
    assert!(
        !record.components.iter().any(|capture| capture.name == "vb"),
        "{:?}",
        record.components
    );
    assert_eq!(record.unit.as_deref(), Some("規則に基づく"));
}

#[test]
fn the_same_key_projects_without_a_transform() {
    let tokens = kisoku_ni_motozuku();
    let source = "key: [$n.lemma, $p.lemma, $vb.span.text]\npattern npv := ^ (?<n> [upos in {NOUN, PROPN, PRON, NUM}]) (?<p> [upos=ADP]) (?<vb> []+) $.\n";
    let (records, stats) = publish(source, &tokens);
    assert_eq!(key_values(&records[0]), ["規則", "に", "基づいている。"]);
    assert_eq!(stats.records_unkeyed, 0);
}

#[test]
fn a_key_reads_substitutions_for_the_written_form_and_not_for_other_attributes() {
    let tokens = mondai_wo_kentou_suru();
    let scoped_ops = r#"transform: [
  {op: "drop_edge", scope: "$vb", edge: "trailing", drop: "[upos in {AUX, ADP, PUNCT}]", keep: "[lemma in {れる, られる, 為る}]"},
  {op: "substitute", scope: "$vb", component: "last", attr: "lemma", table: {為る: "する"}},
  {op: "join", scope: "$vb"}
]
pattern npv := ^ (?<n> [upos in {NOUN, PROPN, PRON, NUM}]) (?<p> [upos=ADP]) (?<vb> []+) $.
"#;
    let written = format!("key: [$vb.span.text]\n{scoped_ops}");
    let (records, _) = publish(&written, &tokens);
    assert_eq!(key_values(&records[0]), ["検討する"]);

    let lemmas = format!("key: [$vb.span.lemma]\n{scoped_ops}");
    let (records, _) = publish(&lemmas, &tokens);
    assert_eq!(key_values(&records[0]), ["検討為る"]);
}

#[test]
fn a_scope_whose_capture_did_not_bind_leaves_the_record_alone() {
    let tokens = [
        token("読む", "読む", "VERB", "終止形-一般"),
        token("です", "です", "AUX", "終止形-一般"),
    ];
    let source = "transform: [{op: \"drop_edge\", scope: \"$absent\", edge: \"trailing\", drop: \"[upos=AUX]\"}, {op: \"join\"}]\npattern p := ^ ((?<absent> [upos=NOUN]) | [upos=VERB]) [upos=AUX] $.\n";
    let (records, _) = publish(source, &tokens);
    let [record] = records.as_slice() else {
        panic!("one record");
    };
    assert_eq!((record.start, record.end), (0, 2));
    assert_eq!(record.unit.as_deref(), Some("読むです"));
}

#[test]
fn a_substitute_is_observable_through_a_key_as_well_as_a_join() {
    let tokens = [token("し", "為る", "AUX", "連用形-一般")];
    let keyed = "key: [$only.text]\ntransform: [{op: \"substitute\", scope: \"$only\", component: \"last\", attr: \"lemma\", table: {為る: \"する\"}}]\npattern p := ^ (?<only> []) $.\n";
    let (records, stats) = publish(keyed, &tokens);
    assert_eq!(key_values(&records[0]), ["する"]);
    assert_eq!(stats.records_unkeyed, 0);

    let inert = "transform: [{op: \"substitute\", component: \"last\", attr: \"lemma\", table: {為る: \"する\"}}]\npattern p := ^ [] $.\n";
    let Err(error) = compile_catalog(
        PatternSource::named("<test>", inert),
        CompileLimits::default(),
    ) else {
        panic!("an unread substitution must be rejected");
    };
    assert!(
        error.to_string().contains("would change nothing"),
        "{error}"
    );
}

#[test]
fn a_malformed_or_undefined_scope_is_rejected() {
    for (source, expected) in [
        (
            "transform: [{op: \"join\", scope: \"vb\"}]\npattern p := ^ (?<vb> []) $.\n",
            "not a capture reference",
        ),
        (
            "transform: [{op: \"join\", scope: \"$nope\"}]\npattern p := ^ (?<vb> []) $.\n",
            "not a capture in this scope",
        ),
    ] {
        let Err(error) = compile_catalog(
            PatternSource::named("<test>", source),
            CompileLimits::default(),
        ) else {
            panic!("the scope must be rejected: {source}");
        };
        assert!(error.to_string().contains(expected), "{error}");
    }
}
