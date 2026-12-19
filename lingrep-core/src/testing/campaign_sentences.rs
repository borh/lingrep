//! Shared sentence inventories for whole-catalog baselines and `lingrep-perf` screens.
//!
//! Combines catalog `examples:` with pre-tokenized JSONL transcripts, raw-text
//! fixtures tokenized on load, and CoNLL-U dependency fixtures.

use crate::fsm::CompiledCatalog;
use crate::token_match::{AttributeKey, TokenAttributeIndex, TokenInfo};

/// Pair of a stable diff label and its tokenized sentence.
pub type LabelledSentence = (String, Vec<TokenInfo>);

/// Expected count of committed fixture sentences (12 in `r7_natsume_tokens.jsonl`,
/// 2 in `r7_aspect_tokens.jsonl`, and 3 in `synthetic.jsonl`).
pub const COMMITTED_FIXTURE_SENTENCES: usize = 17;

const NATSUME: &str = include_str!("../../tests/fixtures/r7_natsume_tokens.jsonl");
const ASPECT: &str = include_str!("../../tests/fixtures/r7_aspect_tokens.jsonl");
const SYNTHETIC: &str = include_str!("../../tests/corpus/synthetic.jsonl");

/// Returns catalog examples followed by committed fixtures in stable order; panics if the fixture count differs from [`COMMITTED_FIXTURE_SENTENCES`].
pub fn baseline_sentences(matcher: &CompiledCatalog) -> Vec<LabelledSentence> {
    let mut sentences = Vec::new();
    for (definition, pattern) in matcher.patterns() {
        let Some(examples) = pattern
            .metadata
            .get("examples")
            .and_then(|value| value.as_array())
        else {
            continue;
        };
        for example in examples.iter().filter_map(|entry| entry.as_str()) {
            sentences.push((
                format!("{definition} :: {example}"),
                super::tokenize_japanese(example),
            ));
        }
    }

    let fixtures = committed_sentences();
    assert_eq!(
        fixtures.len(),
        COMMITTED_FIXTURE_SENTENCES,
        "the fixture loader read a different number of sentences than it did \
         when this baseline was recorded"
    );
    sentences.extend(
        fixtures
            .into_iter()
            .map(|(label, tokens)| (format!("fixture {label}"), tokens)),
    );
    sentences
}

/// Returns committed fixture sentences in deterministic file and position order.
pub fn committed_sentences() -> Vec<LabelledSentence> {
    let mut sentences = Vec::new();
    for (name, text) in [("r7_natsume", NATSUME), ("r7_aspect", ASPECT)] {
        sentences.extend(pre_tokenized(name, text));
    }
    sentences.extend(needs_tokenizing("synthetic", SYNTHETIC));
    sentences
}

/// Sentences from a `lingrep.tokenize/v1` transcript.
fn pre_tokenized(name: &str, text: &str) -> Vec<LabelledSentence> {
    let mut sentences = Vec::new();
    for line in text.lines() {
        let value: serde_json::Value =
            serde_json::from_str(line).expect("every fixture line is JSON");
        if value["type"] != "sentence" {
            continue;
        }
        let data = &value["data"];
        let ordinal = data["corpus_sentence_ordinal"]
            .as_u64()
            .expect("a sentence carries an ordinal");
        let tokens = data["tokens"]
            .as_array()
            .expect("a sentence carries a token array")
            .iter()
            .map(token_from_json)
            .collect();
        sentences.push((format!("{name}:{ordinal}"), tokens));
    }
    assert!(
        !sentences.is_empty(),
        "{name} contributed no sentences, so it is silently not covered"
    );
    sentences
}

/// Sentences from a corpus fixture that stores text rather than tokens.
fn needs_tokenizing(name: &str, text: &str) -> Vec<LabelledSentence> {
    let mut sentences = Vec::new();
    for (position, line) in text.lines().enumerate() {
        let value: serde_json::Value =
            serde_json::from_str(line).expect("every fixture line is JSON");
        let Some(sentence) = value["text"].as_str() else {
            continue;
        };
        assert!(
            value["tokens"].is_null(),
            "{name}:{position} carries tokens; read it as a transcript instead"
        );
        sentences.push((
            format!("{name}:{position}"),
            super::tokenize_japanese(sentence),
        ));
    }
    assert!(
        !sentences.is_empty(),
        "{name} contributed no sentences, so it is silently not covered"
    );
    sentences
}

/// Expected count of committed CoNLL-U dependency fixture sentences in `ud-dependency-witness.conllu`.
pub const COMMITTED_CONLLU_SENTENCES: usize = 5;

const CONLLU_WITNESSES: &str = include_str!("../../tests/fixtures/ud-dependency-witness.conllu");

/// Returns committed CoNLL-U fixture sentences in file order for [`ConlluSyntax`]-bound catalogs.
///
/// Sentences are returned unprojected so callers can project them against a specific catalog's attribute set.
///
/// [`ConlluSyntax`]: super::catalogs::CampaignBinding::ConlluSyntax
pub fn conllu_campaign_sentences() -> Vec<(String, crate::corpus::conllu::Sentence)> {
    let reader = crate::corpus::conllu::Reader::new(
        CONLLU_WITNESSES.as_bytes(),
        "ud-dependency-witness.conllu",
    );
    let sentences: Vec<(String, crate::corpus::conllu::Sentence)> = reader
        .enumerate()
        .map(|(ordinal, sentence)| {
            (
                format!("conllu_witness:{ordinal}"),
                sentence.expect("the committed witness fixture parses"),
            )
        })
        .collect();
    assert_eq!(
        sentences.len(),
        COMMITTED_CONLLU_SENTENCES,
        "the witness loader read a different number of sentences than it did \
         when this baseline was recorded"
    );
    sentences
}

pub fn span_campaign_sentences(
    bound: &crate::fsm::BoundCatalog,
) -> impl Iterator<Item = (String, crate::token_match::BoundTokenSentence)> {
    crate::corpus::conllu::Reader::new(
        include_bytes!("../../tests/fixtures/npcmj-constructions.conllu").as_slice(),
        "npcmj-constructions.conllu",
    )
    .enumerate()
    .map(|(ordinal, sentence)| {
        let tokens = sentence
            .expect("NPCMJ fixture parses")
            .project(bound.projection())
            .expect("NPCMJ fixture projects");
        (format!("npcmj:{ordinal}"), tokens)
    })
}

fn token_from_json(token: &serde_json::Value) -> TokenInfo {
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
}

/// Resolves a canonical attribute key (`text`, `upos`, `unidic.pos1`) or physical
/// UniDic name (with optional `unidic.` prefix) to its [`TokenAttributeIndex`].
pub fn published_attribute_index(key: &str) -> Option<TokenAttributeIndex> {
    AttributeKey::new(key)
        .ok()
        .and_then(|key| TokenAttributeIndex::from_attribute_key(&key))
        .or_else(|| {
            let physical = key.strip_prefix("unidic.").unwrap_or(key);
            TokenAttributeIndex::ALL
                .into_iter()
                .find(|attribute| attribute.pattern_key() == physical)
        })
}
