// Required, not conceded. This module is compiled into two separate test
// crates — the consolidated suites and isolated process-level tests — and each
// sees only its own uses.
//
// Every item here does have a consumer somewhere; checked 2026-07-30. The
// allow cannot tell you that, so verify by hand across `tests/*.rs` rather
// than trusting the build.
#![allow(dead_code)]

use lingrep_core::corpus::{Metadata, metadata_from_json};
use lingrep_core::fsm::{CompileError, DiagnosticCode, Match};
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};

pub fn refuses_with(error: &CompileError, code: DiagnosticCode) -> bool {
    error
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code() == code)
}

/// One token carrying exactly the supplied attributes.
pub fn token_with(attributes: &[(TokenAttributeIndex, &str)]) -> TokenInfo {
    let mut token = TokenInfo::default();
    for (attribute, value) in attributes {
        token.set(*attribute, (*value).into());
    }
    token
}

/// Typed metadata parsed from a JSON literal, or a panic naming the fixture.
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
