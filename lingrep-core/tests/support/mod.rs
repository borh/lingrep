// Shared across multiple integration test binaries; each binary uses a subset of these helpers.
#![allow(dead_code)]

use lingrep_core::corpus::{Metadata, metadata_from_json};
use lingrep_core::fsm::{CompileError, DiagnosticCode, Match};
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};

pub fn rejects_with(error: &CompileError, code: DiagnosticCode) -> bool {
    error
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code() == code)
}

pub fn token_with(attributes: &[(TokenAttributeIndex, &str)]) -> TokenInfo {
    let mut token = TokenInfo::default();
    for (attribute, value) in attributes {
        token.set(*attribute, (*value).into());
    }
    token
}

pub fn metadata(json: serde_json::Value) -> Metadata {
    metadata_from_json(json, "test").expect("metadata types")
}

pub fn full_match(pattern: &str, start: usize, end: usize) -> Match {
    Match {
        witnesses: Box::default(),
        pattern: pattern.into(),
        start,
        end,
        captures: Box::default(),
        graph_bindings: Box::default(),
        interpretations: Box::default(),
        lexical: None,
    }
}

pub fn with_capture(matched: Match, name: &str, start: usize, end: usize) -> Match {
    with_captures(matched, &[(name, start, end)])
}

pub fn with_captures(mut matched: Match, captures: &[(&str, usize, usize)]) -> Match {
    matched.captures = captures
        .iter()
        .map(|&(name, start, end)| lingrep_core::fsm::Capture {
            name: name.into(),
            path: format!("{}/{}", matched.pattern, name).into(),
            start,
            end,
        })
        .collect();
    matched
}

pub fn matched(
    pattern: &str,
    start: usize,
    end: usize,
    captures: &[(&str, usize, usize)],
) -> Match {
    with_captures(full_match(pattern, start, end), captures)
}
