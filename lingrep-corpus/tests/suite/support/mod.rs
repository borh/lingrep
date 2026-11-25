#![allow(clippy::panic, clippy::unwrap_used)]
use std::path::PathBuf;

use lingrep_core::corpus::SourceDocument;
use lingrep_corpus::{CorpusArtifact, PreparedSentenceSource};

pub fn source_document(
    ordinal: u64,
    name: &str,
    target_group_ordinal: u64,
    external_target: bool,
) -> SourceDocument {
    SourceDocument {
        ordinal,
        logical_name: name.into(),
        path: PathBuf::from(format!("/unopened/{name}")),
        target_group_ordinal,
        external_target,
    }
}

pub fn full_sentence_source(artifact: &CorpusArtifact) -> PreparedSentenceSource {
    let schema = artifact.token_schema().unwrap();
    let projection = schema
        .bind_projection(schema.keys().iter().cloned())
        .unwrap();
    artifact.bound_sentence_source(&projection).unwrap()
}
