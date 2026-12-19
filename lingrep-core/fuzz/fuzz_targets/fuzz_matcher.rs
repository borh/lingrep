#![no_main]
use libfuzzer_sys::fuzz_target;
use lingrep_core::fsm::{compile_catalog, CompileLimits, CompiledCatalog, Match, PatternSource};
use lingrep_core::token_match::TokenInfo;
use std::sync::OnceLock;

static PATTERNS: OnceLock<[CompiledCatalog; 3]> = OnceLock::new();

fn get_patterns() -> &'static [CompiledCatalog; 3] {
    PATTERNS.get_or_init(|| {
        let compile = |name, source| {
            compile_catalog(PatternSource::named(name, source), CompileLimits::default())
                .unwrap()
                .matcher
        };
        let fsm_noun = compile("noun.lx", "noun := [unidic.pos1=NOUN].");
        let fsm_verb = compile("verb.lx", "verb := [unidic.pos1=VERB].");
        let fsm_seq = compile("seq.lx", "seq := [unidic.pos1=NOUN] [unidic.pos1=VERB].");

        [fsm_noun, fsm_verb, fsm_seq]
    })
}

fn generate_tokens(data: &[u8]) -> Vec<TokenInfo> {
    let mut tokens = Vec::new();

    let chunk_size = 2;
    for chunk in data.chunks(chunk_size) {
        let mut token = TokenInfo::default();

        if let Some(&byte) = chunk.first() {
            let pos_tags = ["NOUN", "VERB", "AUX", "ADJ", "PART"];
            let tag = pos_tags[byte as usize % pos_tags.len()];
            token.set_pos1(tag);
        }

        if let Some(&byte) = chunk.get(1) {
            let orth = format!("token_{}", byte);
            token.set_orth(orth);
        }

        tokens.push(token);
    }

    tokens
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    let pattern_idx = data[0] % 3;
    let fsm = &get_patterns()[pattern_idx as usize];

    let tokens = generate_tokens(&data[1..]);

    let (pattern, tags): (&str, &[u8]) = match pattern_idx {
        0 => ("noun", &[0]),
        1 => ("verb", &[1]),
        _ => ("seq", &[0, 1]),
    };
    let input: Vec<_> = data[1..].iter().step_by(2).map(|byte| byte % 5).collect();
    let expected = input
        .windows(tags.len())
        .enumerate()
        .filter(|(_, window)| *window == tags)
        .map(|(start, _)| Match {
            pattern: pattern.into(),
            start,
            end: start + tags.len(),
            witnesses: Box::default(),
            captures: Box::default(),
            graph_bindings: Box::default(),
            interpretations: Box::default(),
            lexical: None,
        })
        .collect::<Vec<_>>();
    assert_eq!(fsm.try_find_matches(&tokens).unwrap(), expected);
});
