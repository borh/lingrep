//! Reuse only completed Question scans. Every run has its own budgeted,
//! read-only database so evicting the saved copy cannot interrupt a reader.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lingrep_core::fsm::{DefinitionCoverage, PolicyDropReport};
use lingrep_core::token_match::AttributeKey;
use serde::{Deserialize, Serialize};

use super::{CoordinatorRegistry, CorpusName, ReadyCorpus, RevisionId, RevisionRequest};
use crate::patterns::BoundWordVectors;
use crate::result_index::ResultIndex;
use crate::snapshot::{
    CaptureDescriptor, CompletedSnapshot, DocumentSummary, PatternDescriptor, PatternKey,
    UnavailableAttributes,
};

pub(super) struct Cache {
    root: PathBuf,
    _lock: File,
    executable: blake3::Hash,
    pub(super) limit: u64,
    writer: std::sync::Mutex<()>,
    #[cfg(test)]
    pub(super) hits: std::sync::atomic::AtomicU64,
}

#[derive(Clone)]
pub(super) struct Saved {
    cache: Arc<Cache>,
    key: blake3::Hash,
}

impl CoordinatorRegistry {
    pub(crate) fn with_result_cache(mut self, root: &Path) -> io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(true).create(root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let metadata = root.symlink_metadata()?;
            if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
                return Err(io::Error::other("use a private directory with mode 0700"));
            }
        }
        let lock = File::options()
            .create(true)
            .append(true)
            .open(root.join(".lingrep.lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        let executable = blake3::Hasher::new()
            .update_reader(File::open(std::env::current_exe()?)?)?
            .finalize();
        let inner = Arc::get_mut(&mut self.inner).expect("cache configured before serving");
        let cache = Cache {
            root: root.to_owned(),
            executable,
            _lock: lock,
            limit: inner.index_budget.snapshot().limit_bytes(),
            writer: std::sync::Mutex::new(()),
            #[cfg(test)]
            hits: Default::default(),
        };
        cache.make_room(0)?;
        inner.cache = Some(Arc::new(cache));
        Ok(self)
    }

    pub(crate) fn cache_namespace(&self, headers: &axum::http::HeaderMap) -> Option<uuid::Uuid> {
        self.inner.cache.as_ref()?;
        let existing = headers
            .get_all(axum::http::header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(';'))
            .find_map(|cookie| cookie.trim().strip_prefix("lingrep-results=")?.parse().ok());
        Some(existing.unwrap_or_else(uuid::Uuid::new_v4))
    }

    pub(super) fn cache_entry(
        &self,
        corpus: &CorpusName,
        ready: &ReadyCorpus,
        request: &RevisionRequest,
    ) -> Option<Saved> {
        let cache = self.inner.cache.as_ref()?;
        if !request.index_results {
            return None;
        }
        let identity = serde_json::to_vec(&(
            request.cache_namespace?,
            corpus.as_str(),
            ready.identity.as_str(),
            crate::patterns::word_vectors().map(|table| table.digest().to_hex().to_string()),
            request.source.as_ref(),
            &request.pattern,
            &request.search_scope,
            format!("{:?}", request.run_options),
        ))
        .ok()?;
        Some(Saved {
            cache: Arc::clone(cache),
            key: blake3::keyed_hash(cache.executable.as_bytes(), &identity),
        })
    }
}

impl Cache {
    pub(super) fn make_room(&self, bytes: u64) -> io::Result<()> {
        let mut total = bytes;
        let mut entries = Vec::new();
        for file in fs::read_dir(&self.root)? {
            let file = file?;
            let name = file.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with(".lingrep-part-") {
                fs::remove_file(file.path())?;
            } else if name
                .strip_prefix("lingrep-")
                .and_then(|s| s.strip_suffix(".result"))
                .is_some_and(|s| blake3::Hash::from_hex(s).is_ok())
            {
                let meta = file.metadata()?;
                total = total.saturating_add(meta.len());
                entries.push((meta.modified()?, meta.len(), file.path()));
            }
        }
        entries.sort_unstable();
        for (_, size, path) in entries {
            if total <= self.limit {
                break;
            }
            fs::remove_file(path)?;
            total -= size;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Summary {
    policy_drops: Option<PolicyDropReport>,
    definition_coverage: Option<DefinitionCoverage>,
    named_groups: BTreeMap<String, Vec<PatternKey>>,
    patterns: Box<[PatternDescriptor]>,
    capture_catalog: Box<[CaptureDescriptor]>,
    sections: crate::section_tally::SectionAvailability,
    observed_sentences: u64,
    matched_sentences: u64,
    documents: Option<DocumentSummary>,
    unavailable: Vec<String>,
    attributes: Vec<String>,
}

impl Saved {
    fn path(&self) -> PathBuf {
        self.cache.root.join(format!("lingrep-{}.result", self.key))
    }

    pub(super) fn store(&self, snapshot: &CompletedSnapshot) -> io::Result<()> {
        let Some(index) = &snapshot.result_index else {
            return Ok(());
        };
        let mut database = File::open(index.database_path())?;
        let metadata = serde_json::to_vec(&Summary {
            policy_drops: snapshot.policy_drops.clone(),
            definition_coverage: snapshot.definition_coverage.clone(),
            named_groups: snapshot.named_groups.clone(),
            patterns: snapshot.patterns.clone(),
            capture_catalog: snapshot.capture_catalog.clone(),
            sections: snapshot.sections.clone(),
            observed_sentences: snapshot.observed_sentences,
            matched_sentences: snapshot.matched_sentences,
            documents: snapshot.documents.clone(),
            unavailable: snapshot
                .unavailable_attributes
                .iter()
                .flat_map(|attrs| attrs.keys.iter().map(ToString::to_string))
                .collect(),
            attributes: index
                .publication_attributes()
                .iter()
                .map(ToString::to_string)
                .collect(),
        })?;
        let size = 40 + metadata.len() as u64 + database.metadata()?.len();
        if size > self.cache.limit {
            return Ok(());
        }
        let _guard = self
            .cache
            .writer
            .lock()
            .map_err(|_| io::Error::other("writer stopped"))?;
        self.cache.make_room(size)?;
        let mut output = tempfile::Builder::new()
            .prefix(".lingrep-part-")
            .tempfile_in(&self.cache.root)?;
        output.seek(SeekFrom::Start(32))?;
        output.write_all(&(metadata.len() as u64).to_le_bytes())?;
        output.write_all(&metadata)?;
        if io::copy(&mut database, &mut output)? != database.metadata()?.len() {
            return Err(io::Error::other("short result database copy"));
        }
        let digest = self.checksum(output.as_file_mut())?;
        output.rewind()?;
        output.write_all(digest.as_bytes())?;
        output.persist(self.path())?;
        Ok(())
    }

    fn checksum(&self, file: &mut File) -> io::Result<blake3::Hash> {
        file.seek(SeekFrom::Start(32))?;
        Ok(blake3::Hasher::new_keyed(self.key.as_bytes())
            .update_reader(file)?
            .finalize())
    }

    pub(super) fn restore(
        &self,
        registry: &CoordinatorRegistry,
        ready: &ReadyCorpus,
        revision: RevisionId,
        request: &RevisionRequest,
        provenance: &lingrep_corpus::ProvenanceView,
        vectors_binding: Option<BoundWordVectors>,
    ) -> Option<Arc<CompletedSnapshot>> {
        let mut file = File::open(self.path()).ok()?;
        let mut header = [0; 40];
        file.read_exact(&mut header).ok()?;
        let length = file.metadata().ok()?.len();
        if length > self.cache.limit || self.checksum(&mut file).ok()?.as_bytes() != &header[..32] {
            return None;
        }
        file.seek(SeekFrom::Start(40)).ok()?;
        let len = u64::from_le_bytes(header[32..].try_into().ok()?);
        let bytes = length.checked_sub(40)?.checked_sub(len)?;
        let mut metadata = vec![0; usize::try_from(len).ok()?];
        file.read_exact(&mut metadata).ok()?;
        let summary: Summary = serde_json::from_slice(&metadata).ok()?;
        let runtime = tokio::runtime::Handle::current();
        let scope =
            crate::search_scope::resolve(&request.search_scope, provenance, &runtime).ok()?;
        if ready.sentence_count().ok()?
            != summary
                .observed_sentences
                .checked_add(scope.excluded_sentences)?
        {
            return None;
        }
        let attributes = |names: Vec<String>| {
            names
                .into_iter()
                .map(AttributeKey::new)
                .collect::<Result<Vec<_>, _>>()
                .ok()
        };
        let unavailable = attributes(summary.unavailable)?;
        let space = runtime.block_on(registry.reserve_index_bytes(bytes)).ok()?;
        let directory = ResultIndex::private_directory().ok()?;
        let mut output = File::create(directory.path().join("results.sqlite3")).ok()?;
        if io::copy(&mut file, &mut output).ok()? != bytes {
            return None;
        }
        drop(output);
        let index =
            ResultIndex::open(directory, space, attributes(summary.attributes)?.into()).ok()?;
        #[cfg(test)]
        self.cache
            .hits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(Arc::new(CompletedSnapshot {
            revision,
            corpus_identity: ready.identity.clone(),
            source: request.source.clone(),
            search_scope: request.search_scope.clone(),
            admission: scope.admission,
            cli_arguments: super::scan::cli_arguments(
                ready,
                scope.clause.as_deref(),
                request.run_options.overlaps,
            ),
            excluded_sentences: scope.excluded_sentences,
            vectors_binding,
            run_options: request.run_options,
            oversized_omissions: None,
            unavailable_attributes: (!unavailable.is_empty()).then(|| {
                let analyzer = ready.artifact.analyzer();
                UnavailableAttributes {
                    keys: unavailable.into(),
                    schema: format!("{} {}", analyzer.family, analyzer.profile).into(),
                }
            }),
            result_index: Some(index),
            policy_drops: summary.policy_drops,
            definition_coverage: summary.definition_coverage,
            named_groups: summary.named_groups,
            patterns: summary.patterns,
            match_refs: Box::default(),
            capture_catalog: summary.capture_catalog,
            sections: summary.sections,
            observed_sentences: summary.observed_sentences,
            matched_sentences: summary.matched_sentences,
            documents: summary.documents,
        }))
    }
}
