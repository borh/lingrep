//! Bounded, non-recursive discovery and lifecycle management for prepared
//! artifacts beside a source.
//!
//! Scans read only immediate directory entries and each candidate's bounded
//! manifest; full component verification remains `corpus inspect --verify`.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use crate::{
    AnalysisIdentity, AnalysisInputs, AnalyzerRecord, CorpusArtifact, CorpusError,
    DictionaryFingerprint, IdentityScheme, SourceIdentity, TokenSchemaIdentity, TrustClass,
    artifact::parse_artifact_name, manifest::Manifest,
};

const MANIFEST_NAME: &str = "manifest.json";

/// Prepared realization read from a sibling artifact's manifest without
/// recomputing digests or re-running the analyzer.
///
/// The recorded [`AnalyzerRecord`] carries the semantic identity sealed during
/// the build for exact reuse comparisons.
#[derive(Clone, Debug)]
pub struct SiblingRealization {
    pub path: PathBuf,
    pub scheme: IdentityScheme,
    pub format_generation: u32,
    pub source_identity: SourceIdentity,
    pub analysis_identity: AnalysisIdentity,
    pub analyzer: AnalyzerRecord,
    pub reader: crate::ReaderIdentity,
    pub admission: crate::AdmissionIdentity,
    pub token_schema: TokenSchemaIdentity,
    pub dictionary: DictionaryFingerprint,
    pub trust: TrustClass,
    pub document_count: u64,
    pub sentence_count: u64,
    pub token_count: u64,
    /// Sentence truncation count and byte limit recorded in the manifest, or
    /// `None` when no sentences were truncated.
    pub sentence_truncation: Option<crate::SentenceTruncation>,
}

impl SiblingRealization {
    /// Returns whether the directory's file name matches the canonical artifact
    /// name for the analysis identity and trust class recorded in its manifest.
    #[must_use]
    pub fn is_canonically_named(&self) -> bool {
        self.path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(parse_artifact_name)
            .is_some_and(|parsed| {
                parsed.analysis_identity == self.analysis_identity && parsed.trust == self.trust
            })
    }

    /// Reads the realization whose manifest is at `path/manifest.json`,
    /// regardless of the directory name, under the same manifest size bound as
    /// [`SiblingScan::scan`].
    pub fn read(path: &Path) -> Result<Self, CorpusError> {
        realization(
            path.to_path_buf(),
            &Manifest::open(&path.join(MANIFEST_NAME))?,
        )
    }
}

/// Readable realizations and per-candidate diagnostics from a directory scan.
///
/// Unreadable candidates are collected in `diagnostics` rather than failing the
/// scan, so one damaged entry does not hide readable siblings.
#[derive(Debug, Default)]
pub struct SiblingReport {
    /// Readable realizations, in bytewise path order.
    pub realizations: Vec<SiblingRealization>,
    /// Candidates whose manifest could not be read, in bytewise path order.
    pub diagnostics: Vec<(PathBuf, CorpusError)>,
}

impl SiblingReport {
    /// Returns the realizations whose recorded source identity matches `source`.
    #[must_use]
    pub fn for_source(&self, source: &SourceIdentity) -> Vec<&SiblingRealization> {
        self.realizations
            .iter()
            .filter(|realization| realization.source_identity == *source)
            .collect()
    }
}

/// Returns the parent directory of `path`, substituting `"."` when
/// [`Path::parent`] returns `None` or an empty path (such as for a bare
/// relative file name).
#[must_use]
pub fn containing_directory(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Bounded, non-recursive scan of one directory for prepared realizations.
pub struct SiblingScan;

impl SiblingScan {
    /// Reads every canonical artifact directory sitting immediately in `dir`.
    ///
    /// Fails if `dir` is unreadable, not a directory, or a symbolic link.
    /// Entries without canonical artifact names are skipped; per-candidate
    /// manifest failures are recorded in [`SiblingReport::diagnostics`].
    pub fn scan(dir: &Path) -> Result<SiblingReport, CorpusError> {
        let metadata = fs::symlink_metadata(dir)?;
        if metadata.file_type().is_symlink() {
            return Err(crate::artifact::invalid_artifact(
                "sibling scan rejects a symlinked directory",
            ));
        }
        if !metadata.file_type().is_dir() {
            return Err(CorpusError::ExpectedArtifactDirectory {
                path: dir.to_path_buf(),
            });
        }
        let mut candidates = BTreeSet::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if parse_artifact_name(name).is_none() {
                continue;
            }
            if !entry.file_type()?.is_dir() {
                continue;
            }
            candidates.insert(path);
        }

        let mut report = SiblingReport::default();
        for path in candidates {
            match Manifest::open(&path.join(MANIFEST_NAME)) {
                Ok(manifest) => match realization(path.clone(), &manifest) {
                    Ok(realization) => report.realizations.push(realization),
                    Err(error) => report.diagnostics.push((path, error)),
                },
                Err(error) => report.diagnostics.push((path, error)),
            }
        }
        Ok(report)
    }
}

/// Returns whether `error` indicates an artifact written in an older format
/// generation, manifest schema, or provenance schema than the current build.
#[must_use]
pub fn is_older_format(error: &CorpusError) -> bool {
    match error {
        CorpusError::UnsupportedArtifactGeneration { generation } => {
            *generation < crate::CORPUS_ARTIFACT_FORMAT_GENERATION
        }
        CorpusError::PreparedArtifactRebuildRequired { version } => {
            *version < crate::manifest::MANIFEST_SCHEMA_VERSION
        }
        CorpusError::UnsupportedSchema { component, version } => {
            *component == crate::manifest::PROVENANCE_NAME
                && *version < crate::provenance::SCHEMA_VERSION
        }
        _ => false,
    }
}

/// Returns whether `error` indicates an artifact written in a newer format
/// generation, manifest schema, provenance schema, or unknown manifest field.
#[must_use]
pub fn is_newer_format(error: &CorpusError) -> bool {
    match error {
        CorpusError::UnsupportedArtifactGeneration { generation } => {
            *generation > crate::CORPUS_ARTIFACT_FORMAT_GENERATION
        }
        CorpusError::PreparedArtifactRebuildRequired { version } => {
            *version > crate::manifest::MANIFEST_SCHEMA_VERSION
        }
        CorpusError::UnsupportedSchema { component, version } => {
            *component == crate::manifest::PROVENANCE_NAME
                && *version > crate::provenance::SCHEMA_VERSION
        }
        CorpusError::UnknownManifestField { .. } => true,
        _ => false,
    }
}

/// Reads the `source_identity` field from `path/manifest.json` without running
/// the schema validation of [`SiblingScan::scan`], returning `None` if absent
/// or not a 64-hex-digit digest.
///
/// For older-format artifacts, a match with the current source identity confirms
/// matching source content, whereas inequality may reflect an earlier identity
/// derivation.
#[must_use]
pub fn recorded_source_identity(path: &Path) -> Option<SourceIdentity> {
    let manifest = Manifest::read_untyped(&path.join(MANIFEST_NAME)).ok()?;
    let digest = crate::manifest::decode_digest(manifest["source_identity"].as_str()?, "").ok()?;
    Some(SourceIdentity::from_bytes(digest))
}

/// Total size in bytes of the files under `path`, without following symbolic
/// links.
pub fn artifact_bytes(path: &Path) -> std::io::Result<u64> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Ok(metadata.len());
    }
    let mut total = 0;
    for entry in fs::read_dir(path)? {
        total += artifact_bytes(&entry?.path())?;
    }
    Ok(total)
}

/// Deletes an older-format artifact of `source_name` at `path` and returns its
/// apparent size in bytes.
///
/// Requires `path` to be a real directory (not a symbolic link) with a
/// canonical artifact name for `source_name`, a regular `manifest.json` whose
/// open error satisfies [`is_older_format`], and no [`foreign_entries`]. Uses
/// the two-step rename-and-delete protocol documented on [`remove_realization`].
pub fn remove_older_format(path: &Path, source_name: &str) -> Result<u64, CorpusError> {
    let name = path.file_name().and_then(|name| name.to_str());
    if name
        .and_then(parse_artifact_name)
        .is_none_or(|parsed| parsed.source_name != source_name)
    {
        return Err(cannot_delete(
            path,
            "not a canonical artifact name for this source",
        ));
    }
    remove_in_two_steps(path, ARTIFACT_LAYOUT, |at| {
        if !fs::symlink_metadata(at)?.is_dir() {
            return Err(cannot_delete(at, "not a directory"));
        }
        let manifest = at.join(MANIFEST_NAME);
        if !fs::symlink_metadata(&manifest)?.is_file() {
            return Err(cannot_delete(at, "manifest is not a regular file"));
        }
        match Manifest::open(&manifest) {
            Err(error) if is_older_format(&error) => Ok(()),
            _ => Err(cannot_delete(at, "not written in an older format")),
        }
    })
}

/// Deletes a readable realization of `source_name` at `path` and returns its
/// apparent size in bytes.
///
/// Requires `path` to be a real directory (not a symbolic link) with a
/// canonical artifact name for `source_name` and `expected`, to pass
/// [`CorpusArtifact::open`] with matching `expected` analysis identity, and to
/// contain no [`foreign_entries`].
///
/// Moves the directory to a hidden sibling name and re-verifies it before
/// removing components. Interrupted removals can be discovered with
/// [`prune_leftovers`] and completed with [`finish_prune_leftover`].
pub fn remove_realization(
    path: &Path,
    source_name: &str,
    expected: &AnalysisIdentity,
) -> Result<u64, CorpusError> {
    let name = path.file_name().and_then(|name| name.to_str());
    if name.and_then(parse_artifact_name).is_none_or(|parsed| {
        parsed.source_name != source_name || parsed.analysis_identity != *expected
    }) {
        return Err(cannot_delete(
            path,
            "not the canonical artifact name of this source and identity",
        ));
    }
    remove_in_two_steps(path, ARTIFACT_LAYOUT, |at| {
        if !fs::symlink_metadata(at)?.is_dir() {
            return Err(cannot_delete(at, "not a directory"));
        }
        if *CorpusArtifact::open(at)?.analysis_identity() != *expected {
            return Err(cannot_delete(
                at,
                "its manifest records another analysis identity",
            ));
        }
        Ok(())
    })
}

impl CorpusArtifact {
    /// Removes a corrupt local cache only if its canonical path still refers to
    /// this opened directory and its component inventory is unchanged.
    pub fn discard_corrupt_cache(&self) -> Result<(), CorpusError> {
        #[cfg(not(unix))]
        return Err(std::io::Error::from(std::io::ErrorKind::Unsupported).into());

        #[cfg(unix)]
        {
            let path = self.directory();
            let name = path.file_name().and_then(|name| name.to_str());
            if self.trust_class() != TrustClass::LocallyExecuted
                || name.and_then(parse_artifact_name).is_none_or(|name| {
                    name.trust != self.trust_class()
                        || &name.analysis_identity != self.analysis_identity()
                })
            {
                return Err(cannot_delete(
                    path,
                    "the opened artifact is not a canonical local cache",
                ));
            }
            let components: BTreeSet<_> = self.manifest.components.keys().cloned().collect();
            remove_in_two_steps(path, ARTIFACT_LAYOUT, |at| {
                if !self.opened_directory.matches(&fs::symlink_metadata(at)?)? {
                    return Err(cannot_delete(at, "the opened directory was replaced"));
                }
                if listed_components(at).as_ref() != Some(&components) {
                    return Err(cannot_delete(at, "the component inventory changed"));
                }
                Ok(())
            })?;
            Ok(())
        }
    }
}

/// Returns sorted names of entries in `path` that are not regular-file
/// components listed in `manifest.json`, with a trailing `/` for directories.
///
/// If `manifest.json` is unreadable, every entry is reported as foreign. On
/// Unix, entries on a different device than `path` are foreign, and `path`
/// itself is reported as `"."` if it resides on a different device than its
/// parent.
pub fn foreign_entries(path: &Path) -> Result<Vec<String>, CorpusError> {
    foreign_entries_in(path, ARTIFACT_LAYOUT)
}

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub(crate) descriptor: &'static str,
    pub(crate) components: fn(&Path) -> Option<BTreeSet<String>>,
}

const ARTIFACT_LAYOUT: Layout = Layout {
    descriptor: MANIFEST_NAME,
    components: listed_components,
};

pub(crate) fn foreign_entries_in(path: &Path, layout: Layout) -> Result<Vec<String>, CorpusError> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Err(CorpusError::ExpectedArtifactDirectory {
            path: path.to_path_buf(),
        });
    }
    let mut foreign = Vec::new();
    let parent = fs::symlink_metadata(containing_directory(path))?;
    if !same_device(&parent, &metadata) {
        foreign.push(".".to_owned());
    }
    let listed = (layout.components)(path);
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = fs::symlink_metadata(entry.path())?;
        let component = listed
            .as_ref()
            .is_some_and(|listed| name == layout.descriptor || listed.contains(&name));
        if !component || !kind.is_file() || !same_device(&metadata, &kind) {
            foreign.push(if kind.is_dir() {
                format!("{name}/")
            } else {
                name
            });
        }
    }
    foreign.sort();
    Ok(foreign)
}

fn listed_components(path: &Path) -> Option<BTreeSet<String>> {
    let manifest = Manifest::read_untyped(&path.join(MANIFEST_NAME)).ok()?;
    manifest["components"].as_object().map(|components| {
        components
            .keys()
            .filter(|name| {
                let mut parts = Path::new(name.as_str()).components();
                matches!(parts.next(), Some(std::path::Component::Normal(part)) if part == name.as_str())
                    && parts.next().is_none()
            })
            .cloned()
            .collect()
    })
}

#[cfg(unix)]
fn same_device(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    left.dev() == right.dev()
}

#[cfg(not(unix))]
fn same_device(_left: &fs::Metadata, _right: &fs::Metadata) -> bool {
    true
}

const PRUNE_MARKER: &str = ".pruning-";

/// Hidden directory left behind by an interrupted two-step removal.
#[derive(Clone, Debug)]
pub struct PruneLeftover {
    pub path: PathBuf,
    /// Original directory name before the hidden rename.
    pub published_name: String,
    pub kind: PruneLeftoverKind,
}

/// Artifact kind inferred from a [`PruneLeftover`]'s published name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PruneLeftoverKind {
    /// Prepared artifact with a canonical artifact name.
    Realization,
    /// Count table with any non-canonical published name.
    CountTable,
}

impl PruneLeftover {
    /// Returns foreign entries under this directory, delegating to
    /// [`foreign_entries`] for [`PruneLeftoverKind::Realization`] and to
    /// [`crate::CountTable::foreign_entries`] for
    /// [`PruneLeftoverKind::CountTable`].
    pub fn foreign_entries(&self) -> Result<Vec<String>, CorpusError> {
        foreign_entries_in(&self.path, self.kind.layout())
    }
}

impl PruneLeftoverKind {
    fn layout(self) -> Layout {
        match self {
            Self::Realization => ARTIFACT_LAYOUT,
            Self::CountTable => crate::count_table::TABLE_LAYOUT,
        }
    }
}

pub(crate) fn pruned_name(name: &str) -> Option<&str> {
    let (published, _) = name.strip_prefix('.')?.rsplit_once(PRUNE_MARKER)?;
    (!published.is_empty() && !published.starts_with('.')).then_some(published)
}

/// Lists [`PruneLeftover`] directories immediately in `dir`, sorted bytewise by
/// path.
///
/// Matches real directories (not symbolic links) named
/// `.<published_name>.pruning-<suffix>` where `published_name` does not start
/// with `.`.
pub fn prune_leftovers(dir: &Path) -> std::io::Result<Vec<PruneLeftover>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(published_name) = file_name.to_str().and_then(pruned_name) else {
            continue;
        };
        if entry.file_type()?.is_dir() {
            let kind = if parse_artifact_name(published_name).is_some() {
                PruneLeftoverKind::Realization
            } else {
                PruneLeftoverKind::CountTable
            };
            found.push(PruneLeftover {
                path: entry.path(),
                published_name: published_name.to_owned(),
                kind,
            });
        }
    }
    found.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(found)
}

/// Deletes the [`PruneLeftover`] directory at `path` and returns its apparent
/// size in bytes.
///
/// Fails without deleting anything unless `path` is reported by
/// [`prune_leftovers`] and has no [`PruneLeftover::foreign_entries`].
pub fn finish_prune_leftover(path: &Path) -> Result<u64, CorpusError> {
    let leftover = prune_leftovers(containing_directory(path))
        .ok()
        .and_then(|found| found.into_iter().find(|leftover| leftover.path == path));
    let Some(leftover) = leftover else {
        return Err(cannot_delete(path, "not an interrupted prune"));
    };
    delete_renamed(path, leftover.kind.layout())
}

pub(crate) fn cannot_delete(path: &Path, reason: &str) -> CorpusError {
    crate::artifact::invalid_artifact(format!("cannot delete {}: {reason}", path.display()))
}

pub(crate) fn remove_in_two_steps(
    path: &Path,
    layout: Layout,
    verify: impl Fn(&Path) -> Result<(), CorpusError>,
) -> Result<u64, CorpusError> {
    let verify = |at: &Path| {
        verify(at)?;
        closed(at, layout)
    };
    verify(path)?;
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(cannot_delete(path, "no file name"));
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let hidden = containing_directory(path).join(format!(
        ".{name}{PRUNE_MARKER}{}-{nanos}",
        std::process::id()
    ));
    crate::fs_capability::rename_noreplace(path, &hidden).map_err(|error| {
        CorpusError::Io(crate::error::io_at(
            format!("rename '{}' to", path.display()),
            &hidden,
            error.kind(),
            error,
        ))
    })?;
    if let Err(error) = verify(&hidden) {
        return Err(
            match crate::fs_capability::rename_noreplace(&hidden, path) {
                Ok(()) => error,
                Err(_) => cannot_delete(
                    &hidden,
                    &format!("it changed after the scan and stays under this name: {error}"),
                ),
            },
        );
    }
    delete_renamed(&hidden, layout)
}

fn closed(path: &Path, layout: Layout) -> Result<(), CorpusError> {
    let foreign = foreign_entries_in(path, layout)?;
    if foreign.is_empty() {
        Ok(())
    } else {
        Err(cannot_delete(
            path,
            &format!(
                "it holds entries that are not artifact components: {}",
                foreign.join(", ")
            ),
        ))
    }
}

fn delete_renamed(path: &Path, layout: Layout) -> Result<u64, CorpusError> {
    closed(path, layout)?;
    let listed = (layout.components)(path).unwrap_or_default();
    let bytes = artifact_bytes(path)?;
    let delete = |at: &Path, result: std::io::Result<()>| {
        result.map_err(|error| {
            CorpusError::Io(crate::error::io_at("delete", at, error.kind(), error))
        })
    };
    let descriptor = path.join(layout.descriptor);
    for name in &listed {
        let component = path.join(name);
        if component != descriptor && fs::symlink_metadata(&component).is_ok() {
            delete(&component, fs::remove_file(&component))?;
        }
    }
    if fs::symlink_metadata(&descriptor).is_ok() {
        delete(&descriptor, fs::remove_file(&descriptor))?;
    }
    delete(path, fs::remove_dir(path))?;
    Ok(bytes)
}

fn realization(path: PathBuf, manifest: &Manifest) -> Result<SiblingRealization, CorpusError> {
    let inputs = manifest.analysis_inputs()?;
    Ok(SiblingRealization {
        path,
        scheme: manifest.identity_scheme,
        format_generation: manifest.format_generation,
        source_identity: manifest.source_identity()?,
        analysis_identity: manifest.analysis_identity()?,
        analyzer: manifest.analyzer.clone(),
        reader: inputs.reader(),
        admission: inputs.admission(),
        token_schema: inputs.token_schema(),
        dictionary: manifest.dictionary_fingerprint()?,
        trust: TrustClass::parse(&manifest.trust_class)?,
        document_count: manifest.document_count,
        sentence_count: manifest.sentence_count,
        token_count: manifest.token_count,
        sentence_truncation: manifest.sentence_truncation,
    })
}

/// Target realization parameters compared against a completed [`SiblingReport`].
pub struct RealizationRequest<'a> {
    pub source_identity: SourceIdentity,
    pub analysis: &'a AnalysisInputs,
    pub analyzer: &'a AnalyzerRecord,
    pub trust: TrustClass,
    /// Canonical destination path for publishing this request.
    pub destination: &'a Path,
}

/// Classification of a [`RealizationRequest`] against discovered sibling artifacts.
#[derive(Debug)]
pub enum BuildOutcome {
    /// Existing realization matching the request; contains the path on disk.
    ExactReuse(PathBuf),
    /// Realizations of the same source under a different analysis.
    SiblingOf(Vec<SiblingRealization>),
    /// No reusable artifact or same-source sibling is present.
    Fresh,
    /// The canonical destination exists with a non-matching or unreadable artifact.
    ContradictoryDestination(PathBuf),
}

/// Classifier for build reuse decisions against a completed scan.
pub struct Realization;

impl Realization {
    /// Classifies `request` against `report`.
    ///
    /// Returns [`BuildOutcome::ExactReuse`] only when a sibling matches source,
    /// reader, admission, analyzer semantic identity, token schema, and trust
    /// class, has a canonical name, and passes [`CorpusArtifact::open`]
    /// structural admission (without hashing components; full verification
    /// remains `corpus inspect --verify`).
    pub fn classify(request: &RealizationRequest<'_>, report: &SiblingReport) -> BuildOutcome {
        let same_source = report.for_source(&request.source_identity);
        let exact = same_source.iter().copied().find(|realization| {
            realization.is_canonically_named()
                && realization.reader == request.analysis.reader()
                && realization.admission == request.analysis.admission()
                && realization.token_schema == request.analysis.token_schema()
                && realization.trust == request.trust
                && realization.analyzer.semantic_identity == request.analyzer.semantic_identity
        });
        if let Some(realization) = exact
            && CorpusArtifact::open(&realization.path).is_ok()
        {
            return BuildOutcome::ExactReuse(realization.path.clone());
        }

        if request.destination.exists() {
            return BuildOutcome::ContradictoryDestination(request.destination.to_path_buf());
        }

        if !same_source.is_empty() {
            return BuildOutcome::SiblingOf(same_source.into_iter().cloned().collect());
        }
        BuildOutcome::Fresh
    }
}
