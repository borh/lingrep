#![allow(clippy::panic)]
//! Record transformation tests over UniDic-CWJ tokenizations in
//! `tests/fixtures/r7_natsume_tokens.jsonl` and `tests/fixtures/r7_aspect_tokens.jsonl`.

use lingrep_core::execution::{
    ExecutionError, MatchSink, PolicySink, SentenceLocation, SinkControl,
};
use lingrep_core::fsm::{
    CompileLimits, CompiledCatalog, Match, PatternSource, PublishedRecord, RENDERER_REGISTRY,
    compile_catalog, verify_examples,
};
use lingrep_core::testing::campaign_sentences::published_attribute_index;
use lingrep_core::token_match::{TokenInfo, TokenSequence};

fn sentence(fixture: &str, ordinal: u64) -> Vec<TokenInfo> {
    for line in fixture.lines() {
        let value: serde_json::Value =
            serde_json::from_str(line).expect("every fixture line is JSON");
        if value["type"] != "sentence" {
            continue;
        }
        let data = &value["data"];
        if data["corpus_sentence_ordinal"] != ordinal {
            continue;
        }
        return data["tokens"]
            .as_array()
            .expect("a sentence carries a token array")
            .iter()
            .map(|token| {
                let mut info = TokenInfo::default();
                for (key, value) in token["attributes"]
                    .as_object()
                    .expect("a token carries an attribute map")
                {
                    if let Some(attribute) = published_attribute_index(key) {
                        info.set(
                            attribute,
                            value.as_str().expect("attribute values are strings").into(),
                        );
                    }
                }
                info
            })
            .collect();
    }
    panic!("sentence ordinal {ordinal} is not in the fixture");
}

const NATSUME: &str = include_str!("../fixtures/r7_natsume_tokens.jsonl");
const ASPECT: &str = include_str!("../fixtures/r7_aspect_tokens.jsonl");

const DROP_TRAILING: &str = r#""[upos in {AUX, ADP}]""#;
const DROP_LEADING: &str = r#""[upos in {CCONJ, ADP, SCONJ, PART}]""#;
const KEEP_VOICE_OR_SURU: &str = r#""[lemma in {れる, られる, 為る}]""#;
const STOP_AT_SCONJ: &str = r#""[upos=SCONJ]""#;
const SURU_TABLE: &str = r#"{為る: "する"}"#;
const DROP_TRAILING_WIDE: &str = r#""[upos in {AUX, ADP, PART, PUNCT, SYM}]""#;
const KEEP_VOICE_SURU_OR_NEGATION: &str = r#""[lemma in {れる, られる, 為る, ない}]""#;
const STOP_AT_FUNCTION_WORD: &str = r#""[upos in {ADP, SCONJ, PART}]""#;

struct Row {
    ordinal: u64,
    input: &'static str,
    expected: &'static str,
    transform: String,
}

fn rows() -> Vec<Row> {
    let drop_trailing = |keep: Option<&str>| match keep {
        Some(keep) => {
            format!(
                "{{op: \"drop_edge\", edge: \"trailing\", drop: {DROP_TRAILING}, keep: {keep}}}"
            )
        }
        None => format!("{{op: \"drop_edge\", edge: \"trailing\", drop: {DROP_TRAILING}}}"),
    };
    let drop_leading = format!("{{op: \"drop_edge\", edge: \"leading\", drop: {DROP_LEADING}}}");
    let truncate = format!("{{op: \"truncate_before\", stop: {STOP_AT_SCONJ}}}");
    let substitute_lemma = format!(
        "{{op: \"substitute\", component: \"last\", attr: \"lemma\", table: {SURU_TABLE}}}"
    );
    let join = "{op: \"join\"}";

    vec![
        Row {
            ordinal: 0,
            input: "飛び立つでしょう",
            expected: "飛び立つ",
            transform: format!("[{}, {join}]", drop_trailing(None)),
        },
        Row {
            ordinal: 1,
            input: "考えられませんでした",
            expected: "考えられる",
            transform: format!(
                "[{}, {substitute_lemma}, {join}]",
                drop_trailing(Some(KEEP_VOICE_OR_SURU))
            ),
        },
        Row {
            ordinal: 2,
            input: "扱うかです",
            expected: "扱う",
            transform: format!("[{}, {join}]", drop_trailing(None)),
        },
        Row {
            ordinal: 3,
            input: "突入しちゃう",
            expected: "突入する",
            transform: format!(
                "[{}, {substitute_lemma}, {join}]",
                drop_trailing(Some(KEEP_VOICE_OR_SURU))
            ),
        },
        Row {
            ordinal: 4,
            input: "で囲んである",
            expected: "囲む",
            transform: format!("[{drop_leading}, {truncate}, {substitute_lemma}, {join}]"),
        },
        Row {
            ordinal: 5,
            input: "たらしめている",
            expected: "たらしめる",
            transform: format!("[{truncate}, {substitute_lemma}, {join}]"),
        },
        Row {
            ordinal: 6,
            input: "いるからで",
            expected: "いる",
            transform: format!("[{truncate}, {join}]"),
        },
        Row {
            ordinal: 7,
            input: "いるという",
            expected: "いる",
            transform: format!(
                "[{{op: \"truncate_before\", stop: {STOP_AT_FUNCTION_WORD}}}, {join}]"
            ),
        },
        Row {
            ordinal: 8,
            input: "語ります",
            expected: "語る",
            transform: format!(
                "[{}, {substitute_lemma}, {join}]",
                drop_trailing(Some(KEEP_VOICE_OR_SURU))
            ),
        },
        Row {
            ordinal: 9,
            input: "しました。",
            expected: "する",
            transform: format!(
                "[{{op: \"drop_edge\", edge: \"trailing\", drop: {DROP_TRAILING_WIDE}, \
                  keep: {KEEP_VOICE_OR_SURU}}}, {substitute_lemma}, {join}]"
            ),
        },
        Row {
            ordinal: 10,
            input: "作り上げたか",
            expected: "作り上げる",
            transform: format!(
                "[{{op: \"drop_edge\", edge: \"trailing\", drop: {DROP_TRAILING_WIDE}}}, \
                 {substitute_lemma}, {join}]"
            ),
        },
        Row {
            ordinal: 11,
            input: "見られなかったが",
            expected: "見られない",
            transform: format!(
                "[{truncate}, {{op: \"drop_edge\", edge: \"trailing\", drop: \
                 {DROP_TRAILING}, keep: {KEEP_VOICE_SURU_OR_NEGATION}}}, {substitute_lemma}, \
                 {join}]"
            ),
        },
    ]
}

fn row_catalog(transform: &str) -> String {
    format!("transform: {transform}\npattern verb_complex := ^ []+ $.\n")
}

fn compile(source: &str) -> CompiledCatalog {
    compile_catalog(
        PatternSource::named("<acceptance>", source),
        CompileLimits::default(),
    )
    .expect("the acceptance catalog compiles")
    .matcher
}

fn publish(matcher: &CompiledCatalog, tokens: &[TokenInfo]) -> Vec<PublishedRecord> {
    let mut sink = PolicySink::new(
        Collecting::default(),
        matcher.catalog_policy().clone(),
        matcher.anchor_evaluator(),
    );
    sink.push(&location(), &tokens, &matcher.find_matches(tokens))
        .expect("publication succeeds");
    sink.into_inner().records
}

fn publish_raw(matcher: &CompiledCatalog, tokens: &[TokenInfo]) -> Vec<Match> {
    let mut sink = PolicySink::raw(
        Collecting::default(),
        matcher.catalog_policy().clone(),
        matcher.anchor_evaluator(),
    );
    sink.push(&location(), &tokens, &matcher.find_matches(tokens))
        .expect("publication succeeds");
    sink.into_inner().matches
}

#[derive(Default)]
struct Collecting {
    records: Vec<PublishedRecord>,
    matches: Vec<Match>,
}

impl MatchSink for Collecting {
    type Error = ExecutionError;

    fn push(
        &mut self,
        _location: &SentenceLocation,
        _sentence: &dyn TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        self.matches.extend_from_slice(matches);
        Ok(SinkControl::Continue {
            records_emitted: matches.len(),
        })
    }

    fn push_records(
        &mut self,
        _location: &SentenceLocation,
        _sentence: &dyn TokenSequence,
        records: Vec<PublishedRecord>,
    ) -> Result<SinkControl, ExecutionError> {
        let records_emitted = records.len();
        self.records.extend(records);
        Ok(SinkControl::Continue { records_emitted })
    }
}

fn location() -> SentenceLocation {
    SentenceLocation {
        lookaround_divisions: None,
        source_metadata: None,
        corpus_sentence_ordinal: 0,
        document_id: lingrep_core::corpus::DocumentId::new(0),
        document_ordinal: 0,
        document_sentence_ordinal: 0,
        source_name: std::sync::Arc::from("r7-acceptance"),
    }
}

#[test]
fn every_natsume_ground_truth_row_is_reproduced_by_the_declared_vocabulary() {
    for row in rows() {
        let matcher = compile(&row_catalog(&row.transform));
        let tokens = sentence(NATSUME, row.ordinal);
        let records = publish(&matcher, &tokens);
        let [record] = records.as_slice() else {
            panic!(
                "{}: expected one published record, got {records:?}",
                row.input
            );
        };
        assert_eq!(
            record.unit.as_deref(),
            Some(row.expected),
            "row {} ({})",
            row.ordinal,
            row.input
        );
    }
}

#[test]
fn no_natsume_row_reaches_the_renderer_registry() {
    assert!(
        RENDERER_REGISTRY.is_empty(),
        "adding a renderer must bump POLICY_SEMANTICS_IDENTITY in the same commit"
    );
    for row in rows() {
        let matcher = compile(&row_catalog(&row.transform));
        let policy = matcher
            .catalog_policy()
            .get("verb_complex")
            .expect("the row declares a policy");
        assert!(
            policy.render.is_none(),
            "row {} took the registry path",
            row.ordinal
        );
        assert!(
            !policy.transform.is_empty(),
            "row {} declared no transform at all",
            row.ordinal
        );
    }
}

const ASPECT_CATALOG: &str = r#"
key: [$verb.lemma]
tags: {aspect: {asp_teiru: "ている", asp_tearu: "てある"}}
pattern aspect := (?<verb> [upos=VERB]) ((?<asp_teiru> [text in {て, で}] [lemma=居る]) | (?<asp_tearu> [text in {て, で}] [lemma=有る])).
"#;

#[test]
fn the_aspect_minimal_pair_shares_one_key_and_differs_only_in_its_tag() {
    let matcher = compile(ASPECT_CATALOG);

    let teiru = publish(&matcher, &sentence(ASPECT, 0));
    let tearu = publish(&matcher, &sentence(ASPECT, 1));
    let [teiru] = teiru.as_slice() else {
        panic!("囲んでいる published {teiru:?}");
    };
    let [tearu] = tearu.as_slice() else {
        panic!("囲んである published {tearu:?}");
    };

    assert_eq!(
        teiru.key, tearu.key,
        "the two realizations must carry the identical key"
    );
    assert_eq!(
        teiru.key.as_ref().map(|fields| fields
            .iter()
            .map(|field| (field.name.to_string(), field.value.clone()))
            .collect::<Vec<_>>()),
        Some(vec![("$verb.lemma".to_owned(), "囲む".to_owned())])
    );

    let tag = |record: &PublishedRecord| {
        record
            .tags
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(tag(teiru), vec![("aspect".to_owned(), "ている".to_owned())]);
    assert_eq!(tag(tearu), vec![("aspect".to_owned(), "てある".to_owned())]);
}

#[test]
fn the_aspect_catalog_compiles_without_a_capture_multiplicity_diagnostic() {
    let output = compile_catalog(
        PatternSource::named("<acceptance>", ASPECT_CATALOG),
        CompileLimits::default(),
    )
    .expect("the aspect catalog compiles");
    assert!(
        output.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        output.diagnostics
    );
}

#[test]
fn the_raw_stream_is_untransformed_unkeyed_and_identical_across_catalogs() {
    let transforming = compile(&row_catalog(&rows()[4].transform));
    let plain = compile("pattern verb_complex := ^ []+ $.\n");
    let tokens = sentence(NATSUME, 4);

    let raw = publish_raw(&transforming, &tokens);
    let control = publish_raw(&plain, &tokens);
    assert_eq!(
        raw, control,
        "declaring a transform must not change the canonical stream"
    );

    let [record] = raw.as_slice() else {
        panic!("expected one raw record, got {raw:?}");
    };
    assert_eq!(
        (record.pattern.as_str(), record.start, record.end),
        ("verb_complex", 0, tokens.len()),
        "the raw span keeps every token the transform would have removed"
    );

    let published = publish(&transforming, &tokens);
    let [published] = published.as_slice() else {
        panic!("expected one published record");
    };
    assert_eq!(published.unit.as_deref(), Some("囲む"));
    assert_eq!((published.start, published.end), (1, 2));
    assert_eq!(
        published.raw, *record,
        "raw identity travels with the published record"
    );
}

#[test]
fn documented_claims_are_reverified_against_the_records_a_transform_publishes() {
    let source = format!(
        "examples: [\"飛び立つでしょう\"]\noutput_name: \"published\"\ntransform: {}\npattern verb_complex := ^ []+ $.\n",
        rows()[0].transform
    );
    let matcher = compile(&source);
    let tokens = sentence(NATSUME, 0);
    let report = verify_examples(&matcher, &|text| {
        assert_eq!(
            text, "飛び立つでしょう",
            "the example reached the tokenizer"
        );
        tokens.clone()
    });

    assert_eq!(report.failures, Vec::new());
    assert_eq!(
        report.post_policy_checked, 1,
        "a transforming catalog must be re-checked, not skipped"
    );
    assert_eq!(
        report.post_policy_failures,
        Vec::new(),
        "the transformed record still publishes under the declared name"
    );
}
