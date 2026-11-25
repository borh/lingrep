use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

use roaring::RoaringTreemap;
use serde::Deserialize;

use crate::CorpusArtifact;

const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExclusionFile {
    analysis_identity: String,
    sentence_ordinals: Vec<u64>,
}

pub struct SentenceExclusions {
    pub ordinals: Arc<RoaringTreemap>,
    pub file_digest: blake3::Hash,
}

impl SentenceExclusions {
    /// Reads a run-level list bound to the artifact's analysis identity and sentence ordinals.
    pub fn read(path: &Path, artifact: &CorpusArtifact) -> io::Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(invalid("file exceeds 16 MiB"));
        }
        let input: ExclusionFile = serde_json::from_slice(&bytes)?;
        if input.analysis_identity != artifact.analysis_identity().to_string() {
            return Err(invalid(
                "analysis identity does not match the prepared corpus",
            ));
        }
        let mut ordinals = RoaringTreemap::new();
        for ordinal in input.sentence_ordinals {
            if ordinal >= artifact.sentence_count() {
                return Err(invalid(format!(
                    "sentence ordinal {ordinal} is out of range"
                )));
            }
            ordinals.insert(ordinal);
        }
        Ok(Self {
            ordinals: Arc::new(ordinals),
            file_digest: blake3::hash(&bytes),
        })
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
