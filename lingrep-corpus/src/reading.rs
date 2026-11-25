//! Reading sidecars: each document of a Markdown artifact rendered to HTML,
//! with a map from every stored sentence to the rendered text it came from.
//!
//! A sidecar is a directory beside the artifact, not inside it. It is keyed
//! by the artifact's analysis identity, its source identity and
//! [`MARKDOWN_RENDERER_REVISION`], and [`ReadingSidecar::open`] rejects a
//! sidecar whose key differs from the caller's. Its contents are a function
//! of the key alone, so two builds write identical bytes.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lingrep_core::analysis::{AnalysisView, NormalizationPolicy, ViewSpan};
use lingrep_core::corpus::markdown_dialect::read_markdown_sentence_lines;
use lingrep_core::corpus::markdown_render::{
    MARKDOWN_RENDERER_REVISION, RenderedDocument, render_markdown,
};
use lingrep_core::corpus::{CorpusFormat, CorpusReadConfig, MarkdownReaderConfig};
use lingrep_core::execution::CancellationFlag;
use memmap2::Mmap;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::publication::StagingDirectory;
use crate::sidecar::{self, EnvelopeError, HEADER, KeyFields};
use crate::{
    AnalysisIdentity, CorpusArtifact, CorpusError, DocumentId, ObservedSources, ReaderIdentity,
    SentenceId, SourceIdentity, SourceObservation, format_identity,
};

pub const READING_SIDECAR_FORMAT: &str = "lingrep.reading-sidecar";
pub const READING_SIDECAR_VERSION: u32 = 1;

const DOCUMENT_OFFSETS: &str = "document_offsets.u64";
const DOCUMENT_SENTENCES: &str = "document_sentences.u64";
const RECORDS: &str = "records.zst";
const ZSTD_LEVEL: i32 = 9;
const DOCUMENT_BATCH: usize = 64;
const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
const MAX_WINDOW_LOG: u32 = 26;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadingSidecarKey {
    pub analysis_identity: AnalysisIdentity,
    pub source_identity: SourceIdentity,
    pub renderer_revision: String,
}

impl ReadingSidecarKey {
    pub fn for_artifact(artifact: &CorpusArtifact) -> Self {
        Self {
            analysis_identity: *artifact.analysis_identity(),
            source_identity: *artifact.source_identity(),
            renderer_revision: MARKDOWN_RENDERER_REVISION.to_owned(),
        }
    }

    fn fields(&self) -> KeyFields<3> {
        [
            ("analysis identity", self.analysis_identity.to_string()),
            ("source identity", self.source_identity.to_string()),
            ("renderer revision", self.renderer_revision.clone()),
        ]
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ReadingSidecarError {
    #[error(transparent)]
    Publication(#[from] crate::PublicationError),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("reading sidecar header is not valid: {0}")]
    Header(#[from] serde_json::Error),
    #[error(transparent)]
    Corpus(#[from] CorpusError),
    #[error(
        "{path} is a {found} version {version} sidecar, not {READING_SIDECAR_FORMAT} version {READING_SIDECAR_VERSION}; rebuild it with `ling corpus render`"
    )]
    UnsupportedFormat {
        path: PathBuf,
        found: String,
        version: u32,
    },
    #[error(
        "Rendered text in '{path}' was built with a different {field}. Rebuild it with 'ling corpus render' (saved: {found}; current: {expected})"
    )]
    KeyMismatch {
        path: PathBuf,
        field: &'static str,
        expected: String,
        found: String,
    },
    #[error(
        "Markdown reader settings do not match the corpus (requested: {found}, recorded: {expected}). Render with the original --md-* options and a compatible ling version. The hashes cannot recover the original options. If you cannot reproduce the reader settings, rebuild with 'ling corpus build ROOT --output NEW_ARTIFACT' and use the same --md-* options to build and render"
    )]
    ReaderMismatch { expected: String, found: String },
    #[error(
        "the source tree has source identity {found}, but the artifact records {expected}; render from the tree the artifact was built from"
    )]
    SourceMismatch { expected: String, found: String },
    #[error("re-reading {source_name} does not reproduce the stored sentences: {detail}")]
    ReplayMismatch { source_name: String, detail: String },
    #[error("reading sidecar {component} record exceeds {limit} bytes")]
    RecordLimit {
        component: &'static str,
        limit: usize,
    },
    #[error("reading sidecar is corrupt: {0}")]
    Corrupt(String),
    #[error("{0}")]
    OutOfRange(String),
    #[error(
        "destination already exists at {0}; the existing sidecar was preserved; choose a new --output directory"
    )]
    DestinationExists(PathBuf),
    #[error("reading sidecar writing was cancelled")]
    Cancelled,
}

impl From<EnvelopeError> for ReadingSidecarError {
    fn from(error: EnvelopeError) -> Self {
        match error {
            EnvelopeError::Io(error) => Self::Io(error),
            EnvelopeError::Header(error) => Self::Header(error),
            EnvelopeError::UnsupportedFormat {
                path,
                found,
                version,
            } => Self::UnsupportedFormat {
                path,
                found,
                version,
            },
            EnvelopeError::KeyMismatch {
                path,
                field,
                expected,
                found,
            } => Self::KeyMismatch {
                path,
                field,
                expected,
                found,
            },
            EnvelopeError::DestinationExists(path) => Self::DestinationExists(path),
            EnvelopeError::Publication(error) => Self::Publication(error),
        }
    }
}

fn corrupt(message: impl Into<String>) -> ReadingSidecarError {
    ReadingSidecarError::Corrupt(message.into())
}

fn record_limit(component: &'static str) -> ReadingSidecarError {
    ReadingSidecarError::RecordLimit {
        component,
        limit: MAX_RECORD_BYTES,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    format: String,
    version: u32,
    key: ReadingSidecarKey,
    documents: u64,
    sentences: u64,
    records_bytes: u64,
    records_blake3: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Segment(u32, u32, u32, u32, u32);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockRecord {
    html: String,
    regions: Vec<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SentenceRecord {
    block: u32,
    segments: Vec<Segment>,
}

#[derive(Clone, Debug, Default)]
struct Regions {
    classes: String,
    ends: Vec<u32>,
}

impl Regions {
    fn push(&mut self, classes: &str) -> Result<(), std::num::TryFromIntError> {
        let end = u32::try_from(self.classes.len() + classes.len())?;
        self.classes.push_str(classes);
        self.ends.push(end);
        Ok(())
    }

    fn len(&self) -> usize {
        self.ends.len()
    }

    fn get(&self, region: usize) -> Option<&str> {
        let end = *self.ends.get(region)? as usize;
        let start = region
            .checked_sub(1)
            .map_or(0, |previous| self.ends[previous] as usize);
        self.classes.get(start..end)
    }
}

impl Serialize for Regions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq((0..self.len()).filter_map(|region| self.get(region)))
    }
}

impl<'de> Deserialize<'de> for Regions {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Append<'a>(&'a mut Regions);

        impl<'de> serde::de::DeserializeSeed<'de> for Append<'_> {
            type Value = ();

            fn deserialize<D: serde::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<(), D::Error> {
                deserializer.deserialize_str(self)
            }
        }

        impl serde::de::Visitor<'_> for Append<'_> {
            type Value = ();

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a string of region classes")
            }

            fn visit_str<E: serde::de::Error>(self, classes: &str) -> Result<(), E> {
                self.0
                    .push(classes)
                    .map_err(|_| E::custom("text for region classes exceeds u32::MAX bytes"))
            }
        }

        struct List;

        impl<'de> serde::de::Visitor<'de> for List {
            type Value = Regions;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a list of strings, one for each region")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Regions, A::Error> {
                let mut regions = Regions::default();
                while seq.next_element_seed(Append(&mut regions))?.is_some() {}
                Ok(regions)
            }
        }

        deserializer.deserialize_seq(List)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentRecord {
    source_name: String,
    regions: Regions,
    blocks: Vec<BlockRecord>,
    container_blocks: Vec<u32>,
    sentences: Vec<SentenceRecord>,
}

#[derive(Clone, Copy, Debug)]
struct RenderedCharacter {
    character: char,
    container: u32,
    utf16: u32,
}

fn rendered_characters(document: &RenderedDocument, line: usize) -> Vec<RenderedCharacter> {
    let mut characters = Vec::new();
    for run in document.runs.iter().filter(|run| run.line == line) {
        let mut utf16 = run.utf16_start;
        for character in run.text.chars() {
            characters.push(RenderedCharacter {
                character,
                container: run.container,
                utf16,
            });
            utf16 += character.len_utf16() as u32;
        }
    }
    characters
}

/// The rendered character each code point of `source` is drawn as, if any.
///
/// `source` is the admitted text of one sentence before normalization, so
/// it is drawn verbatim unless the Markdown dialect removed markup the
/// renderer keeps, such as a table's cell separators or a footnote
/// reference. Only then are the two aligned by their longest common
/// subsequence, over at most 4096 characters.
fn rendered_positions(source: &str, rendered: &[RenderedCharacter]) -> Vec<Option<usize>> {
    let source_length = source.chars().count();
    let rendered_text: String = rendered.iter().map(|r| r.character).collect();
    if let Some(byte_start) = rendered_text.find(source) {
        let start = rendered_text
            .get(..byte_start)
            .expect("substring starts at a character boundary")
            .chars()
            .count();
        return (start..start + source_length).map(Some).collect();
    }
    let mut positions = vec![None; source_length];
    const MAX_DIFF_CHARACTERS: usize = 4096;
    if source_length.saturating_add(rendered.len()) > MAX_DIFF_CHARACTERS {
        return positions;
    }
    let source_characters: Vec<char> = source.chars().collect();
    let rendered_characters: Vec<char> = rendered.iter().map(|r| r.character).collect();
    for operation in similar::capture_diff_slices(
        similar::Algorithm::Myers,
        &source_characters,
        &rendered_characters,
    ) {
        if let similar::DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = operation
        {
            for offset in 0..len {
                positions[old_index + offset] = Some(new_index + offset);
            }
        }
    }
    positions
}

/// Maps the stored text of a sentence to the rendered characters of its
/// source. `stored` is `source` after the normalization policy, aligned to it.
///
/// Each run of stored code points that the alignment maps to the same source
/// code points is one unit: a code point NFC kept, or a composition such as
/// か U+3099 → が. A unit whose source is drawn as consecutive characters of
/// one element becomes a segment, or extends the previous one when both are
/// one stored code point per UTF-16 unit; any other unit is left unmapped.
fn align(source: &str, stored: &AnalysisView, rendered: &[RenderedCharacter]) -> Vec<Segment> {
    let positions = rendered_positions(source, rendered);
    let map = stored.map();
    let mut segments: Vec<Segment> = Vec::new();
    let mut view_start = 0;
    while view_start < map.view_len() {
        let source_span = map.to_source(ViewSpan::new(view_start, view_start + 1));
        let mut view_end = view_start + 1;
        while view_end < map.view_len()
            && map.to_source(ViewSpan::new(view_end, view_end + 1)) == source_span
        {
            view_end += 1;
        }
        let drawn: Option<Vec<RenderedCharacter>> = (source_span.start()..source_span.end())
            .map(|position| positions[position as usize].map(|index| rendered[index]))
            .collect();
        let unit = drawn.filter(|drawn| {
            drawn.windows(2).all(|pair| {
                pair[1].container == pair[0].container
                    && pair[1].utf16 == pair[0].utf16 + pair[0].character.len_utf16() as u32
            })
        });
        if let Some(first) = unit.as_ref().and_then(|drawn| drawn.first()) {
            let units: u32 = unit
                .iter()
                .flatten()
                .map(|drawn| drawn.character.len_utf16() as u32)
                .sum();
            let length = view_end - view_start;
            match segments.last_mut() {
                Some(segment)
                    if length == 1
                        && units == 1
                        && segment.1 == segment.4
                        && segment.0 + segment.1 == view_start
                        && segment.2 == first.container
                        && segment.3 + segment.4 == first.utf16 =>
                {
                    segment.1 += 1;
                    segment.4 += 1;
                }
                _ => segments.push(Segment(
                    view_start,
                    length,
                    first.container,
                    first.utf16,
                    units,
                )),
            }
        }
        view_start = view_end;
    }
    segments
}

fn covered(segments: &[Segment], chars: &Range<u32>) -> u32 {
    segments
        .iter()
        .map(|segment| {
            let end = segment.0 + segment.1;
            chars
                .end
                .min(end)
                .saturating_sub(chars.start.max(segment.0))
        })
        .sum()
}

/// A rendered stretch of one `data-c` element's text content, in UTF-16
/// units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HighlightRange {
    pub container: u32,
    pub utf16_start: u32,
    pub utf16_end: u32,
}

fn highlight(segments: &[Segment], chars: &Range<u32>) -> Vec<HighlightRange> {
    segments
        .iter()
        .filter_map(|segment| {
            let start = chars.start.max(segment.0);
            let end = chars.end.min(segment.0 + segment.1);
            if start >= end {
                return None;
            }
            Some(if segment.1 == segment.4 {
                HighlightRange {
                    container: segment.2,
                    utf16_start: segment.3 + (start - segment.0),
                    utf16_end: segment.3 + (end - segment.0),
                }
            } else {
                HighlightRange {
                    container: segment.2,
                    utf16_start: segment.3,
                    utf16_end: segment.3 + segment.4,
                }
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadingSidecarStats {
    pub documents: u64,
    pub sentences: u64,
    /// Sentences whose every character maps to rendered text.
    pub sentences_rendered_in_full: u64,
    /// Sentences none of whose characters map to rendered text.
    pub sentences_without_rendered_text: u64,
    /// Total size of published files, including the header.
    pub bytes: u64,
}

/// The Markdown reader revision shipped with ling 0.8.1.
const RENDERABLE_EARLIER_MARKDOWN_READER_REVISION: u32 = 12;

pub struct ReadingSidecarWriter<'a> {
    artifact: &'a CorpusArtifact,
    reader: MarkdownReaderConfig,
    normalization: NormalizationPolicy,
    destination: PathBuf,
    pool: Option<Arc<rayon::ThreadPool>>,
}

impl<'a> ReadingSidecarWriter<'a> {
    /// Starts a sidecar at `destination`, which must not exist, and rejects
    /// `reader` unless it is the reading the artifact records.
    pub fn new(
        artifact: &'a CorpusArtifact,
        reader: MarkdownReaderConfig,
        destination: &Path,
    ) -> Result<Self, ReadingSidecarError> {
        if destination.exists() {
            return Err(ReadingSidecarError::DestinationExists(
                destination.to_path_buf(),
            ));
        }
        let normalization = match artifact.manifest.analyzer.normalization.as_str() {
            "nfc" => NormalizationPolicy::Nfc,
            _ => NormalizationPolicy::None,
        };
        let found = ReaderIdentity::derive(
            &CorpusReadConfig::new(CorpusFormat::Markdown, reader.clone()),
            normalization,
        );
        let expected = artifact.analysis_inputs()?.reader();
        let earlier = ReaderIdentity::derive_markdown_at(
            &reader,
            RENDERABLE_EARLIER_MARKDOWN_READER_REVISION,
            normalization,
        );
        if found != expected && earlier != expected {
            return Err(ReadingSidecarError::ReaderMismatch {
                expected: format_identity(expected.as_bytes()),
                found: format_identity(found.as_bytes()),
            });
        }
        Ok(Self {
            artifact,
            reader,
            normalization,
            destination: destination.to_path_buf(),
            pool: None,
        })
    }

    /// Runs document rendering and compression on `pool` instead of Rayon's global pool.
    #[must_use]
    pub fn with_pool(mut self, pool: Arc<rayon::ThreadPool>) -> Self {
        self.pool = Some(pool);
        self
    }

    /// Renders every document and stages the sidecar.
    ///
    /// `observed` must have the artifact's source identity. `read_source`
    /// returns source bytes for each logical document name; the bytes returned
    /// across all calls must reproduce that identity. Once `cancellation` is raised
    /// this fails with [`ReadingSidecarError::Cancelled`] and removes the
    /// staging directory.
    pub async fn write(
        self,
        observed: &ObservedSources,
        read_source: impl Fn(&str) -> io::Result<Vec<u8>> + Sync,
        cancellation: &CancellationFlag,
    ) -> Result<StagedReadingSidecar, ReadingSidecarError> {
        let artifact = self.artifact;
        if observed.source_identity() != artifact.source_identity() {
            return Err(ReadingSidecarError::SourceMismatch {
                expected: format_identity(artifact.source_identity().as_bytes()),
                found: format_identity(observed.source_identity().as_bytes()),
            });
        }
        let view = artifact.provenance_view().await?;
        let ranges: std::collections::HashMap<u64, (u64, u64)> = view
            .document_sentence_ranges()
            .await?
            .into_iter()
            .map(|(id, first, count)| (id, (first, count)))
            .collect();
        let mut documents = Vec::new();
        let mut next_sentence = 0;
        for ordinal in 0..artifact.document_count() {
            let document = artifact.locations.document(ordinal)?;
            let (first, count) = ranges.get(&ordinal).copied().unwrap_or((next_sentence, 0));
            if document.document_id.get() != ordinal || first != next_sentence {
                return Err(corrupt(format!(
                    "document {ordinal} is not the next dense, contiguous document"
                )));
            }
            next_sentence = first + count;
            documents.push((document.source_name, first..next_sentence));
        }
        if next_sentence != artifact.sentence_count() {
            return Err(corrupt("documents do not cover the artifact's sentences"));
        }

        let staging = StagingDirectory::create_beside(&self.destination)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "destination has no file name")
        })?;
        let mut records = staged_file(&staging.path, RECORDS)?;
        let mut hasher = blake3::Hasher::new();
        let mut offsets = vec![0_u64];
        let mut stats = ReadingSidecarStats {
            documents: documents.len() as u64,
            sentences: next_sentence,
            ..ReadingSidecarStats::default()
        };
        let rendered_sources = SourceObservation::new();
        for batch in documents.chunks(DOCUMENT_BATCH) {
            if cancellation.is_cancelled() {
                return Err(ReadingSidecarError::Cancelled);
            }
            let mut stored = Vec::with_capacity(batch.len());
            for (source_name, sentences) in batch {
                let bytes = read_source(source_name)?;
                rendered_sources
                    .begin_source(source_name)
                    .map_err(CorpusError::from)?;
                rendered_sources
                    .update_source_bytes(&bytes)
                    .map_err(CorpusError::from)?;
                rendered_sources.end_source().map_err(CorpusError::from)?;
                let mut texts = Vec::with_capacity((sentences.end - sentences.start) as usize);
                for sentence in sentences.clone() {
                    texts.push(
                        view.sentence_analysis(SentenceId::new(sentence))
                            .await?
                            .text,
                    );
                }
                stored.push((texts, bytes));
            }
            let frames: Vec<Result<(Vec<u8>, DocumentStats), ReadingSidecarError>> =
                crate::in_pool(self.pool.as_deref(), || {
                    batch
                        .par_iter()
                        .zip(stored)
                        .map(|((source_name, _), (texts, bytes))| {
                            let record = self.document_record(source_name, &texts, &bytes)?;
                            let stats = DocumentStats::of(&record, &texts);
                            validate_rendered_size(&record)?;
                            let json = serde_json::to_vec(&record)?;
                            if json.len() > MAX_RECORD_BYTES {
                                return Err(record_limit("decompressed"));
                            }
                            let frame = zstd::bulk::compress(&json, ZSTD_LEVEL)?;
                            if frame.len() > MAX_RECORD_BYTES {
                                return Err(record_limit("compressed"));
                            }
                            Ok((frame, stats))
                        })
                        .collect()
                });
            for frame in frames {
                let (frame, document) = frame?;
                records.write_all(&frame)?;
                hasher.update(&frame);
                offsets.push(offsets.last().copied().unwrap_or(0) + frame.len() as u64);
                stats.sentences_rendered_in_full += document.rendered_in_full;
                stats.sentences_without_rendered_text += document.without_rendered_text;
            }
        }
        let rendered_sources = rendered_sources.finish().map_err(CorpusError::from)?;
        if rendered_sources.source_identity() != artifact.source_identity() {
            return Err(ReadingSidecarError::SourceMismatch {
                expected: format_identity(artifact.source_identity().as_bytes()),
                found: format_identity(rendered_sources.source_identity().as_bytes()),
            });
        }
        finish_file(records)?;
        write_u64s(&staging.path, DOCUMENT_OFFSETS, &offsets)?;
        let mut sentence_starts: Vec<u64> = documents
            .iter()
            .map(|(_, sentences)| sentences.start)
            .collect();
        sentence_starts.push(next_sentence);
        write_u64s(&staging.path, DOCUMENT_SENTENCES, &sentence_starts)?;
        let header = Header {
            format: READING_SIDECAR_FORMAT.to_owned(),
            version: READING_SIDECAR_VERSION,
            key: ReadingSidecarKey::for_artifact(artifact),
            documents: stats.documents,
            sentences: stats.sentences,
            records_bytes: offsets.last().copied().unwrap_or(0),
            records_blake3: hasher.finalize().to_hex().to_string(),
        };
        let mut file = staged_file(&staging.path, HEADER)?;
        file.write_all(&serde_json::to_vec_pretty(&header)?)?;
        finish_file(file)?;
        if cancellation.is_cancelled() {
            return Err(ReadingSidecarError::Cancelled);
        }
        Ok(StagedReadingSidecar {
            staging,
            destination: self.destination,
            stats,
        })
    }

    fn document_record(
        &self,
        source_name: &str,
        stored: &[String],
        bytes: &[u8],
    ) -> Result<DocumentRecord, ReadingSidecarError> {
        let replay = |detail: String| ReadingSidecarError::ReplayMismatch {
            source_name: source_name.to_owned(),
            detail,
        };
        let source = lingrep_core::text_input::decode_document(bytes)
            .map_err(|error| replay(error.to_string()))?;
        let lines = read_markdown_sentence_lines(io::Cursor::new(source), self.reader.clone())
            .map_err(|error| replay(error.to_string()))?;
        if lines.len() != stored.len() {
            return Err(replay(format!(
                "the reader admits {} sentences, and the artifact stores {}",
                lines.len(),
                stored.len()
            )));
        }
        let rendered = render_markdown(source);
        if rendered.blocks.is_empty() && !stored.is_empty() {
            return Err(replay("the document renders no block".into()));
        }
        let mut sentences = Vec::with_capacity(stored.len());
        for (index, (line, text)) in lines.iter().zip(stored).enumerate() {
            let admitted = self.normalization.apply_aligned(&line.text);
            if admitted.text() != text {
                return Err(replay(format!(
                    "sentence {index} on line {} differs from the stored text",
                    line.line
                )));
            }
            let segments = align(
                &line.text,
                &admitted,
                &rendered_characters(&rendered, line.line),
            );
            let block = segments.first().map_or_else(
                || {
                    rendered
                        .blocks
                        .partition_point(|block| block.first_line <= line.line)
                        .saturating_sub(1) as u32
                },
                |segment| rendered.container_blocks[segment.2 as usize],
            );
            sentences.push(SentenceRecord { block, segments });
        }
        Ok(DocumentRecord {
            source_name: source_name.to_owned(),
            regions: {
                let mut regions = Regions::default();
                for classes in &rendered.regions {
                    regions.push(classes).map_err(|_| {
                        replay("text for region classes exceeds u32::MAX bytes".into())
                    })?;
                }
                regions
            },
            blocks: rendered
                .blocks
                .into_iter()
                .map(|block| BlockRecord {
                    html: block.html,
                    regions: block.regions,
                })
                .collect(),
            container_blocks: rendered.container_blocks,
            sentences,
        })
    }
}

struct DocumentStats {
    rendered_in_full: u64,
    without_rendered_text: u64,
}

impl DocumentStats {
    fn of(record: &DocumentRecord, texts: &[String]) -> Self {
        let mut stats = Self {
            rendered_in_full: 0,
            without_rendered_text: 0,
        };
        for (sentence, text) in record.sentences.iter().zip(texts) {
            let length = text.chars().count() as u32;
            let mapped = covered(&sentence.segments, &(0..length));
            stats.rendered_in_full += u64::from(mapped == length);
            stats.without_rendered_text += u64::from(mapped == 0 && length > 0);
        }
        stats
    }
}

fn staged_file(directory: &Path, name: &str) -> io::Result<io::BufWriter<File>> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(directory.join(name))?;
    Ok(io::BufWriter::with_capacity(1 << 20, file))
}

fn finish_file(writer: io::BufWriter<File>) -> io::Result<()> {
    writer
        .into_inner()
        .map_err(io::IntoInnerError::into_error)?
        .sync_all()
}

fn write_u64s(directory: &Path, name: &str, values: &[u64]) -> io::Result<()> {
    let mut file = staged_file(directory, name)?;
    for value in values {
        file.write_all(&value.to_le_bytes())?;
    }
    finish_file(file)
}

/// A complete sidecar in its staging directory, not yet visible at its
/// destination. Dropping it removes the staging directory.
pub struct StagedReadingSidecar {
    staging: StagingDirectory,
    destination: PathBuf,
    stats: ReadingSidecarStats,
}

impl StagedReadingSidecar {
    /// Renames the staged sidecar to its destination without replacing
    /// anything there.
    pub fn publish(mut self) -> Result<ReadingSidecarStats, ReadingSidecarError> {
        self.stats.bytes = sidecar::publish(&mut self.staging, &self.destination)?;
        Ok(self.stats)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageRequest {
    /// The block that holds this sentence, and the blocks around it.
    Around(SentenceId),
    /// This block of the document and the blocks after it.
    From(DocumentId, u32),
    /// The blocks of the document before this block.
    Before(DocumentId, u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadingDocument {
    pub document: DocumentId,
    pub source_name: String,
    pub block_count: u32,
    /// The document's stored sentences, as corpus sentence ordinals.
    pub sentences: Range<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentenceAnchor {
    pub sentence: SentenceId,
    pub ranges: Vec<HighlightRange>,
}

/// Consecutive blocks of one document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadingPage {
    pub document: DocumentId,
    pub blocks: Range<u32>,
    pub html: String,
    /// Every sentence with rendered text on the page, in sentence order.
    pub anchors: Vec<SentenceAnchor>,
    pub previous: Option<PageRequest>,
    pub next: Option<PageRequest>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OccurrenceAnchor {
    pub document: DocumentId,
    /// The block that holds the occurrence's sentence.
    pub block: u32,
    pub ranges: Vec<HighlightRange>,
    /// Whether every character of the occurrence maps to rendered text.
    pub exact: bool,
}

/// Document reads accept at most 64 MiB each of compressed data, decoded
/// JSON and expanded HTML, with a Zstd window of at most 64 MiB.
pub struct ReadingSidecar {
    path: PathBuf,
    header: Header,
    document_offsets: crate::mapped_index::U64Index,
    document_sentences: crate::mapped_index::U64Index,
    records: Option<Mmap>,
}

fn read_u64s(
    path: &Path,
    count: u64,
) -> Result<crate::mapped_index::U64Index, ReadingSidecarError> {
    crate::mapped_index::U64Index::open(path, count).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidData {
            corrupt(error.to_string())
        } else {
            ReadingSidecarError::Io(error)
        }
    })
}

fn read_header(path: &Path) -> Result<Header, ReadingSidecarError> {
    Ok(sidecar::read_header(
        path,
        READING_SIDECAR_FORMAT,
        READING_SIDECAR_VERSION,
    )?)
}

fn ascending(values: &[u64], last: u64) -> bool {
    values.first() == Some(&0)
        && values.last() == Some(&last)
        && values.windows(2).all(|pair| pair[0] <= pair[1])
}

fn select_blocks(costs: &[usize], start: Selection, max_bytes: usize) -> Range<usize> {
    let (mut low, mut high, forward, backward) = match start {
        Selection::Around(block) => (block, block + 1, true, true),
        Selection::From(block) => (block, block + 1, true, false),
        Selection::Before(block) => (block - 1, block, false, true),
    };
    let mut used = costs[low];
    loop {
        let mut moved = false;
        if forward && high < costs.len() && used + costs[high] <= max_bytes {
            used += costs[high];
            high += 1;
            moved = true;
        }
        if backward && low > 0 && used + costs[low - 1] <= max_bytes {
            low -= 1;
            used += costs[low];
            moved = true;
        }
        if !moved {
            return low..high;
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Selection {
    Around(usize),
    From(usize),
    Before(usize),
}

fn region_open(regions: &Regions, region: u32) -> String {
    let classes = regions.get(region as usize).unwrap_or_default();
    let mut tag = String::from("<div class=\"");
    for character in classes.chars() {
        match character {
            '&' => tag.push_str("&amp;"),
            '<' => tag.push_str("&lt;"),
            '>' => tag.push_str("&gt;"),
            '"' => tag.push_str("&quot;"),
            other => tag.push(other),
        }
    }
    tag.push_str(&format!("\" data-region=\"{region}\">"));
    tag
}

const REGION_CLOSE: &str = "</div>";

fn validate_rendered_size(record: &DocumentRecord) -> Result<(), ReadingSidecarError> {
    let add = |total: usize, bytes: usize| {
        total
            .checked_add(bytes)
            .filter(|total| *total <= MAX_RECORD_BYTES)
            .ok_or_else(|| record_limit("rendered"))
    };
    record.blocks.iter().try_fold(0, |total, block| {
        block
            .regions
            .iter()
            .try_fold(add(total, block.html.len())?, |total, region| {
                let classes = record
                    .regions
                    .get(*region as usize)
                    .ok_or_else(|| corrupt("region index out of range"))?;
                let tag = add(
                    total,
                    region_open(&Regions::default(), *region).len() + REGION_CLOSE.len(),
                )?;
                classes.bytes().try_fold(tag, |total, byte| {
                    add(
                        total,
                        match byte {
                            b'&' => 5,
                            b'<' | b'>' => 4,
                            b'"' => 6,
                            _ => 1,
                        },
                    )
                })
            })
    })?;
    Ok(())
}

fn block_cost(record: &DocumentRecord, block: &BlockRecord) -> usize {
    block.html.len()
        + block
            .regions
            .iter()
            .map(|region| region_open(&record.regions, *region).len() + REGION_CLOSE.len())
            .sum::<usize>()
}

fn assemble(record: &DocumentRecord, blocks: Range<usize>) -> String {
    let mut html = String::new();
    let mut open: Vec<u32> = Vec::new();
    for block in &record.blocks[blocks] {
        let shared = open
            .iter()
            .zip(&block.regions)
            .take_while(|(open, wanted)| open == wanted)
            .count();
        for _ in shared..open.len() {
            html.push_str(REGION_CLOSE);
        }
        open.truncate(shared);
        for region in &block.regions[shared..] {
            html.push_str(&region_open(&record.regions, *region));
            open.push(*region);
        }
        html.push_str(&block.html);
    }
    for _ in &open {
        html.push_str(REGION_CLOSE);
    }
    html
}

impl ReadingSidecar {
    /// Opens the sidecar at `path` and rejects it unless its key equals
    /// `expected`. Checks the format version and the index files; the
    /// records are checked by [`Self::verify`].
    pub fn open(path: &Path, expected: &ReadingSidecarKey) -> Result<Self, ReadingSidecarError> {
        let header = read_header(path)?;
        sidecar::check_key(path, expected.fields(), header.key.fields())?;
        let index_count = header
            .documents
            .checked_add(1)
            .ok_or_else(|| corrupt("document count exceeds the index format limit"))?;
        let document_offsets = read_u64s(&path.join(DOCUMENT_OFFSETS), index_count)?;
        let document_sentences = read_u64s(&path.join(DOCUMENT_SENTENCES), index_count)?;
        if !ascending(&document_offsets, header.records_bytes)
            || !ascending(&document_sentences, header.sentences)
        {
            return Err(corrupt(
                "document offsets or sentence ranges are not ascending",
            ));
        }
        if header.records_bytes > isize::MAX as u64 {
            return Err(corrupt("records exceed the addressable size"));
        }
        let file = File::open(path.join(RECORDS))?;
        if file.metadata()?.len() != header.records_bytes {
            return Err(corrupt(format!(
                "{RECORDS} is not {} bytes",
                header.records_bytes
            )));
        }
        // SAFETY: a published sidecar is immutable for every open reader, as
        // an artifact's components are (crate documentation).
        let records = (header.records_bytes > 0)
            .then(|| unsafe { Mmap::map(&file) })
            .transpose()?;
        Ok(Self {
            path: path.to_path_buf(),
            header,
            document_offsets,
            document_sentences,
            records,
        })
    }

    /// The key of the sidecar at `path`, read from its header without opening
    /// its index or records.
    pub fn read_key(path: &Path) -> Result<ReadingSidecarKey, ReadingSidecarError> {
        Ok(read_header(path)?.key)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn key(&self) -> &ReadingSidecarKey {
        &self.header.key
    }

    pub fn document_count(&self) -> u64 {
        self.header.documents
    }

    fn document_index(&self, document: DocumentId) -> Result<usize, ReadingSidecarError> {
        if document.get() < self.header.documents {
            Ok(document.get() as usize)
        } else {
            Err(ReadingSidecarError::OutOfRange(format!(
                "document {} is not among the sidecar's {} documents",
                document.get(),
                self.header.documents
            )))
        }
    }

    fn document_of(&self, sentence: SentenceId) -> Result<usize, ReadingSidecarError> {
        if sentence.get() >= self.header.sentences {
            return Err(ReadingSidecarError::OutOfRange(format!(
                "sentence {} is not among the sidecar's {} sentences",
                sentence.get(),
                self.header.sentences
            )));
        }
        Ok(self
            .document_sentences
            .partition_point(|first| *first <= sentence.get())
            - 1)
    }

    fn record(&self, index: usize) -> Result<DocumentRecord, ReadingSidecarError> {
        let start = self.document_offsets[index] as usize;
        let end = self.document_offsets[index + 1] as usize;
        let frame = self
            .records
            .as_ref()
            .and_then(|records| records.get(start..end))
            .unwrap_or_default();
        if frame.len() > MAX_RECORD_BYTES {
            return Err(record_limit("compressed"));
        }
        let decode_error = |error| corrupt(format!("document {index}: {error}"));
        let mut decoder = zstd::stream::read::Decoder::new(frame).map_err(decode_error)?;
        decoder
            .window_log_max(MAX_WINDOW_LOG)
            .map_err(decode_error)?;
        let mut json = Vec::new();
        decoder
            .by_ref()
            .take(MAX_RECORD_BYTES as u64)
            .read_to_end(&mut json)
            .map_err(decode_error)?;
        if decoder.read(&mut [0]).map_err(decode_error)? != 0 {
            return Err(record_limit("decompressed"));
        }
        let record: DocumentRecord = serde_json::from_slice(&json)
            .map_err(|error| corrupt(format!("document {index}: {error}")))?;
        let sentences = self.document_sentences[index + 1] - self.document_sentences[index];
        let blocks = record.blocks.len() as u32;
        let containers = record.container_blocks.len() as u32;
        let regions = record.regions.len() as u32;
        if record.sentences.len() as u64 != sentences
            || record.container_blocks.iter().any(|block| *block >= blocks)
            || record
                .blocks
                .iter()
                .flat_map(|block| &block.regions)
                .any(|region| *region >= regions)
            || record.sentences.iter().any(|sentence| {
                let mut previous_end = 0;
                sentence.block >= blocks
                    || sentence.segments.iter().any(|segment| {
                        let Some(end) = segment.0.checked_add(segment.1) else {
                            return true;
                        };
                        let invalid = segment.2 >= containers
                            || segment.1 == 0
                            || segment.4 == 0
                            || segment.0 < previous_end
                            || segment.3.checked_add(segment.4).is_none();
                        previous_end = end;
                        invalid
                    })
            })
        {
            return Err(corrupt(format!(
                "document {index} does not match the index"
            )));
        }
        validate_rendered_size(&record)?;
        Ok(record)
    }

    pub fn document(&self, document: DocumentId) -> Result<ReadingDocument, ReadingSidecarError> {
        let index = self.document_index(document)?;
        let record = self.record(index)?;
        Ok(ReadingDocument {
            document,
            source_name: record.source_name,
            block_count: record.blocks.len() as u32,
            sentences: self.document_sentences[index]..self.document_sentences[index + 1],
        })
    }

    /// Consecutive blocks whose HTML totals at most `max_html_bytes`, unless
    /// the first block alone is larger.
    pub fn page(
        &self,
        request: PageRequest,
        max_html_bytes: usize,
    ) -> Result<ReadingPage, ReadingSidecarError> {
        let index = match request {
            PageRequest::Around(sentence) => self.document_of(sentence)?,
            PageRequest::From(document, _) | PageRequest::Before(document, _) => {
                self.document_index(document)?
            }
        };
        let record = self.record(index)?;
        Ok(self.page_of(&record, index, request, max_html_bytes)?.0)
    }

    /// The page around `sentence`, as [`Self::page`] gives it, and where the
    /// characters `chars` of its stored text are rendered on that page. The
    /// anchor is not exact when some of those characters are rendered on no
    /// block of the page.
    pub fn page_at(
        &self,
        sentence: SentenceId,
        chars: Range<u32>,
        max_html_bytes: usize,
    ) -> Result<(ReadingPage, OccurrenceAnchor), ReadingSidecarError> {
        let index = self.document_of(sentence)?;
        let record = self.record(index)?;
        let (page, containers) = self.page_of(
            &record,
            index,
            PageRequest::Around(sentence),
            max_html_bytes,
        )?;
        let mut occurrence = self.occurrence(&record, index, sentence, &chars);
        let ranges = occurrence.ranges.len();
        occurrence
            .ranges
            .retain(|range| containers.binary_search(&range.container).is_ok());
        occurrence.exact &= occurrence.ranges.len() == ranges;
        Ok((page, occurrence))
    }

    /// The page `request` selects from the document `record`, and the
    /// containers of its blocks in ascending order.
    fn page_of(
        &self,
        record: &DocumentRecord,
        index: usize,
        request: PageRequest,
        max_html_bytes: usize,
    ) -> Result<(ReadingPage, Vec<u32>), ReadingSidecarError> {
        let first_sentence = self.document_sentences[index];
        let selection = match request {
            PageRequest::Around(sentence) => {
                let local = (sentence.get() - first_sentence) as usize;
                Selection::Around(record.sentences[local].block as usize)
            }
            PageRequest::From(_, block) => Selection::From(block as usize),
            PageRequest::Before(_, block) => Selection::Before(block as usize),
        };
        let count = record.blocks.len();
        let valid = match selection {
            Selection::Around(block) | Selection::From(block) => block < count,
            Selection::Before(block) => block > 0 && block <= count,
        };
        if !valid {
            return Err(ReadingSidecarError::OutOfRange(format!(
                "{request:?} is outside the document's {count} blocks"
            )));
        }
        let costs: Vec<usize> = record
            .blocks
            .iter()
            .map(|block| block_cost(record, block))
            .collect();
        let blocks = select_blocks(&costs, selection, max_html_bytes);
        let html = assemble(record, blocks.clone());
        let containers: Vec<u32> = (0..record.container_blocks.len() as u32)
            .filter(|container| {
                blocks.contains(&(record.container_blocks[*container as usize] as usize))
            })
            .collect();
        let anchors = record
            .sentences
            .iter()
            .enumerate()
            .filter_map(|(local, sentence)| {
                let ranges: Vec<HighlightRange> = highlight(&sentence.segments, &(0..u32::MAX))
                    .into_iter()
                    .filter(|range| containers.binary_search(&range.container).is_ok())
                    .collect();
                (!ranges.is_empty()).then(|| SentenceAnchor {
                    sentence: SentenceId::new(first_sentence + local as u64),
                    ranges,
                })
            })
            .collect();
        let document = DocumentId::new(index as u64);
        let page = ReadingPage {
            document,
            previous: (blocks.start > 0)
                .then_some(PageRequest::Before(document, blocks.start as u32)),
            next: (blocks.end < count).then_some(PageRequest::From(document, blocks.end as u32)),
            blocks: blocks.start as u32..blocks.end as u32,
            html,
            anchors,
        };
        Ok((page, containers))
    }

    /// Where the characters `chars` of `sentence`'s stored text are rendered.
    pub fn anchor(
        &self,
        sentence: SentenceId,
        chars: Range<u32>,
    ) -> Result<OccurrenceAnchor, ReadingSidecarError> {
        let index = self.document_of(sentence)?;
        let record = self.record(index)?;
        Ok(self.occurrence(&record, index, sentence, &chars))
    }

    fn occurrence(
        &self,
        record: &DocumentRecord,
        index: usize,
        sentence: SentenceId,
        chars: &Range<u32>,
    ) -> OccurrenceAnchor {
        let local = (sentence.get() - self.document_sentences[index]) as usize;
        let stored = &record.sentences[local];
        let mapped = covered(&stored.segments, chars);
        OccurrenceAnchor {
            document: DocumentId::new(index as u64),
            block: stored.block,
            ranges: highlight(&stored.segments, chars),
            exact: mapped == chars.end.saturating_sub(chars.start),
        }
    }

    /// Checks the records digest; reads the whole records file once.
    pub fn verify_digest(&self) -> Result<(), ReadingSidecarError> {
        let digest = blake3::hash(self.records.as_deref().unwrap_or_default());
        if digest.to_hex().as_str() != self.header.records_blake3 {
            return Err(corrupt("records digest differs from the header"));
        }
        Ok(())
    }

    /// Checks the records digest and decodes every record; reads the whole
    /// sidecar.
    pub fn verify(&self) -> Result<(), ReadingSidecarError> {
        self.verify_digest()?;
        for index in 0..self.header.documents as usize {
            self.record(index)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_header_has_a_fixed_json_spelling() {
        let header = Header {
            format: READING_SIDECAR_FORMAT.into(),
            version: READING_SIDECAR_VERSION,
            key: ReadingSidecarKey {
                analysis_identity: AnalysisIdentity::from_bytes([0x0a; 32]),
                source_identity: SourceIdentity::from_bytes([0x0b; 32]),
                renderer_revision: MARKDOWN_RENDERER_REVISION.into(),
            },
            documents: 2,
            sentences: 3,
            records_bytes: 4,
            records_blake3: "0c".repeat(32),
        };
        let golden = r#"{
  "format": "lingrep.reading-sidecar",
  "version": 1,
  "key": {
    "analysis_identity": "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
    "source_identity": "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
    "renderer_revision": "lingrep-core/markdown-render/5"
  },
  "documents": 2,
  "sentences": 3,
  "records_bytes": 4,
  "records_blake3": "0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c"
}"#;
        assert_eq!(
            String::from_utf8(serde_json::to_vec_pretty(&header).expect("JSON")).expect("UTF-8"),
            golden
        );
        let read: Header = serde_json::from_str(golden).expect("read");
        assert_eq!(read.key, header.key);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sparse_indexes_open_under_a_small_heap_limit() {
        const CHILD: &str = "LINGREP_SPARSE_READING_INDEX";
        let count = 1u64 << 26;
        if let Some(path) = std::env::var_os(CHILD) {
            let values = read_u64s(Path::new(&path), count).expect("open sparse index");
            assert_eq!(values.len() as u64, count);
            assert_eq!(values.last(), Some(&0));
            return;
        }
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("index.u64");
        File::create(&path)
            .expect("create")
            .set_len(count * 8)
            .expect("sparse length");
        let output = std::process::Command::new("sh")
            .args(["-c", "ulimit -c 0; ulimit -d 131072; exec \"$1\" --exact reading::tests::sparse_indexes_open_under_a_small_heap_limit --test-threads=1", "sh"])
            .arg(std::env::current_exe().expect("test executable"))
            .env(CHILD, &path).output().expect("child");
        assert!(
            output.status.success(),
            "{:?}: {} {}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn characters(text: &str, container: u32) -> Vec<RenderedCharacter> {
        let mut utf16 = 0;
        text.chars()
            .map(|character| {
                let rendered = RenderedCharacter {
                    character,
                    container,
                    utf16,
                };
                utf16 += character.len_utf16() as u32;
                rendered
            })
            .collect()
    }

    fn record_fixture(frame: &[u8], sentences: u64) -> (tempfile::TempDir, ReadingSidecar) {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path();
        let key = ReadingSidecarKey {
            analysis_identity: AnalysisIdentity::from_bytes([0x0a; 32]),
            source_identity: SourceIdentity::from_bytes([0x0b; 32]),
            renderer_revision: MARKDOWN_RENDERER_REVISION.into(),
        };
        let header = Header {
            format: READING_SIDECAR_FORMAT.into(),
            version: READING_SIDECAR_VERSION,
            key: key.clone(),
            documents: 1,
            sentences,
            records_bytes: frame.len() as u64,
            records_blake3: blake3::hash(frame).to_hex().to_string(),
        };
        fs::write(
            path.join(HEADER),
            serde_json::to_vec(&header).expect("JSON"),
        )
        .expect("header");
        fs::write(
            path.join(DOCUMENT_OFFSETS),
            [0u64.to_le_bytes(), (frame.len() as u64).to_le_bytes()].concat(),
        )
        .expect("offsets");
        fs::write(
            path.join(DOCUMENT_SENTENCES),
            [0u64.to_le_bytes(), sentences.to_le_bytes()].concat(),
        )
        .expect("sentences");
        fs::write(path.join(RECORDS), frame).expect("records");
        let sidecar = ReadingSidecar::open(path, &key).expect("open");
        (directory, sidecar)
    }

    fn paged_record(blocks: u32) -> DocumentRecord {
        DocumentRecord {
            source_name: "a.md".into(),
            regions: Regions::default(),
            blocks: (0..blocks)
                .map(|index| BlockRecord {
                    html: format!("<p data-c=\"{index}\">猫𝑥</p>"),
                    regions: Vec::new(),
                })
                .collect(),
            container_blocks: (0..blocks).collect(),
            sentences: (0..blocks)
                .map(|index| SentenceRecord {
                    block: index,
                    segments: vec![Segment(0, 1, index, 0, 1), Segment(1, 1, index, 1, 2)],
                })
                .collect(),
        }
    }

    #[test]
    fn malformed_segment_ranges_are_rejected_before_projection() {
        for segments in [
            vec![Segment(u32::MAX, 1, 0, 0, 1)],
            vec![Segment(0, 1, 0, u32::MAX, 1)],
            vec![Segment(0, u32::MAX, 0, 0, u32::MAX), Segment(0, 1, 0, 0, 1)],
            vec![Segment(0, 2, 0, 0, 2), Segment(1, 1, 0, 2, 1)],
            vec![Segment(0, 1, 0, 0, 0)],
        ] {
            let mut record = paged_record(1);
            record.sentences[0].segments = segments;
            let json = serde_json::to_vec(&record).expect("JSON");
            let frame = zstd::stream::encode_all(json.as_slice(), 1).expect("frame");
            let (_directory, sidecar) = record_fixture(&frame, 1);
            for result in [
                sidecar.verify(),
                sidecar
                    .page(PageRequest::Around(SentenceId::new(0)), 1024)
                    .map(|_| ()),
                sidecar.anchor(SentenceId::new(0), 0..u32::MAX).map(|_| ()),
                sidecar
                    .page_at(SentenceId::new(0), 0..u32::MAX, 1024)
                    .map(|_| ()),
            ] {
                assert!(matches!(result, Err(ReadingSidecarError::Corrupt(_))));
            }
        }
    }

    #[test]
    fn tiny_reads_reject_high_compression_records_before_json_decoding() {
        let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 1).expect("encoder");
        for _ in 0..8193 {
            encoder.write_all(&[b' '; 8192]).expect("padding");
        }
        encoder
            .write_all(&serde_json::to_vec(&paged_record(1)).expect("JSON"))
            .expect("record");
        let frame = encoder.finish().expect("frame");
        assert!(frame.len() < 65536);
        let (_directory, sidecar) = record_fixture(&frame, 1);
        for error in [
            sidecar.document(DocumentId::new(0)).err(),
            sidecar
                .page(PageRequest::From(DocumentId::new(0), 0), 1)
                .err(),
            sidecar.anchor(SentenceId::new(0), 0..1).err(),
            sidecar.verify().err(),
        ] {
            assert!(
                error
                    .is_some_and(|error| error.to_string().contains("decompressed record exceeds"))
            );
        }
    }

    #[test]
    fn oversized_compressed_records_are_rejected_before_decoding() {
        let frame = vec![0; 64 * 1024 * 1024 + 1];
        let (_directory, sidecar) = record_fixture(&frame, 1);
        let error = sidecar
            .document(DocumentId::new(0))
            .expect_err("reject frame");
        assert!(
            error.to_string().contains("compressed record exceeds"),
            "{error}"
        );
    }

    #[test]
    fn small_records_with_oversized_decoder_windows_are_rejected() {
        let json = serde_json::to_vec(&paged_record(1)).expect("JSON");
        let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0, 0x88];
        let block = ((json.len() as u32) << 3) | 1;
        frame.extend_from_slice(&block.to_le_bytes()[..3]);
        frame.extend_from_slice(&json);
        assert_eq!(
            zstd::bulk::decompress(&frame, json.len()).expect("valid frame"),
            json
        );
        let (_directory, sidecar) = record_fixture(&frame, 1);
        assert!(matches!(
            sidecar.document(DocumentId::new(0)),
            Err(ReadingSidecarError::Corrupt(_))
        ));
    }

    #[test]
    fn empty_regions_decode_within_twice_the_json_record_size() {
        let count = 1 << 20;
        let mut json = String::from(r#"{"source_name":"a","regions":["#);
        for region in 0..count {
            json.push_str(if region == 0 { r#""""# } else { r#","""# });
        }
        json.push_str(r#"],"blocks":[],"container_blocks":[],"sentences":[]}"#);
        let frame = zstd::bulk::compress(json.as_bytes(), 19).expect("compress");
        let (_directory, sidecar) = record_fixture(&frame, 0);
        let record = sidecar.record(0).expect("record");
        assert_eq!(record.regions.len(), count);
        let decoded = record.regions.classes.capacity()
            + record.regions.ends.capacity() * std::mem::size_of::<u32>();
        assert!(
            decoded <= 2 * json.len(),
            "{decoded} bytes from {}",
            json.len()
        );
    }

    #[test]
    fn regions_round_trip_through_their_encoding() {
        let mut regions = Regions::default();
        for classes in ["outer", "", "a b", "猫"] {
            regions.push(classes).expect("region");
        }
        let json = serde_json::to_string(&regions).expect("JSON");
        assert_eq!(json, r#"["outer","","a b","猫"]"#);
        let decoded: Regions = serde_json::from_str(&json).expect("decode");
        assert_eq!(
            (0..decoded.len())
                .map(|region| decoded.get(region))
                .collect::<Vec<_>>(),
            [Some("outer"), Some(""), Some("a b"), Some("猫")]
        );
        assert_eq!(decoded.get(4), None);
    }

    #[test]
    fn escaped_regions_are_bounded_before_page_assembly() {
        let mut record = paged_record(1);
        record
            .regions
            .push(&"\"".repeat(12 * 1024 * 1024))
            .expect("region");
        record.blocks[0].regions.push(0);
        let frame =
            zstd::bulk::compress(&serde_json::to_vec(&record).expect("JSON"), 1).expect("compress");
        let (_directory, sidecar) = record_fixture(&frame, 1);
        let error = sidecar
            .page(PageRequest::From(DocumentId::new(0), 0), 1)
            .expect_err("reject expanded HTML");
        assert!(
            error.to_string().contains("rendered record exceeds"),
            "{error}"
        );
    }

    #[test]
    fn multiple_pages_preserve_html_and_unicode_anchors() {
        let record = paged_record(100);
        let frame =
            zstd::bulk::compress(&serde_json::to_vec(&record).expect("JSON"), 1).expect("compress");
        let (_directory, sidecar) = record_fixture(&frame, 100);
        sidecar.verify().expect("verify");
        assert_eq!(
            sidecar
                .document(DocumentId::new(0))
                .expect("document")
                .block_count,
            100
        );
        let mut request = Some(PageRequest::From(DocumentId::new(0), 0));
        let mut html = String::new();
        let mut pages = 0;
        while let Some(next) = request {
            let page = sidecar.page(next, 100).expect("page");
            assert!(page.html.len() <= 100);
            for anchor in &page.anchors {
                let index = anchor.sentence.get() as u32;
                let occurrence = sidecar.anchor(anchor.sentence, 1..2).expect("anchor");
                assert!(occurrence.exact);
                assert_eq!(
                    occurrence.ranges,
                    [HighlightRange {
                        container: index,
                        utf16_start: 1,
                        utf16_end: 3
                    }]
                );
            }
            html.push_str(&page.html);
            pages += 1;
            request = page.next;
        }
        assert!(pages > 20);
        assert_eq!(html, assemble(&record, 0..100));
    }

    #[test]
    fn an_occurrence_opened_with_its_page_keeps_only_the_ranges_the_page_shows() {
        let mut record = paged_record(3);
        record.sentences[1].segments = vec![Segment(0, 1, 1, 0, 1), Segment(1, 1, 2, 0, 1)];
        let frame =
            zstd::bulk::compress(&serde_json::to_vec(&record).expect("JSON"), 1).expect("compress");
        let (_directory, sidecar) = record_fixture(&frame, 3);
        let sentence = SentenceId::new(1);
        let (page, occurrence) = sidecar.page_at(sentence, 0..2, 1).expect("page");
        assert_eq!(
            page,
            sidecar
                .page(PageRequest::Around(sentence), 1)
                .expect("page")
        );
        assert_eq!(page.blocks, 1..2);
        assert_eq!(
            occurrence,
            OccurrenceAnchor {
                document: DocumentId::new(0),
                block: 1,
                ranges: vec![HighlightRange {
                    container: 1,
                    utf16_start: 0,
                    utf16_end: 1
                }],
                exact: false,
            }
        );
        let (_, whole) = sidecar.page_at(sentence, 0..2, 1024).expect("page");
        assert!(whole.exact);
        assert_eq!(whole.ranges.len(), 2);
    }

    #[test]
    fn overflowing_document_dimensions_return_corruption_errors() {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path();
        let key = ReadingSidecarKey {
            analysis_identity: AnalysisIdentity::from_bytes([0x0a; 32]),
            source_identity: SourceIdentity::from_bytes([0x0b; 32]),
            renderer_revision: MARKDOWN_RENDERER_REVISION.into(),
        };
        let mut header = Header {
            format: READING_SIDECAR_FORMAT.into(),
            version: READING_SIDECAR_VERSION,
            key: key.clone(),
            documents: 0,
            sentences: 0,
            records_bytes: 0,
            records_blake3: blake3::hash(&[]).to_hex().to_string(),
        };
        fs::write(path.join(DOCUMENT_OFFSETS), 0u64.to_le_bytes()).expect("offsets");
        fs::write(path.join(DOCUMENT_SENTENCES), 0u64.to_le_bytes()).expect("sentences");
        fs::write(path.join(RECORDS), []).expect("records");
        for documents in [0, u64::MAX, u64::MAX / 8, u64::MAX / 8 + 1] {
            header.documents = documents;
            fs::write(
                path.join(HEADER),
                serde_json::to_vec(&header).expect("JSON"),
            )
            .expect("header");
            let result = ReadingSidecar::open(path, &key);
            if documents == 0 {
                assert!(result.is_ok());
            } else {
                assert!(
                    matches!(result, Err(ReadingSidecarError::Corrupt(_))),
                    "documents = {documents}"
                );
            }
        }
    }

    #[test]
    fn nonexact_text_at_the_diff_limit_retains_matching_characters() {
        let stored = "a".repeat(2048);
        let rendered = characters(&format!("{}b", "a".repeat(2047)), 0);
        let segments = align(&stored, &AnalysisView::unchanged(&stored), &rendered);
        assert_eq!(covered(&segments, &(0..2048)), 2047);
        assert_eq!(segments, [Segment(0, 2047, 0, 0, 2047)]);
    }

    #[test]
    fn wide_exact_text_preserves_scalar_and_utf16_offsets() {
        let stored = format!("{}𝑥", "あ".repeat(10000));
        let rendered = characters(&format!("前{stored}後"), 3);
        let segments = align(&stored, &AnalysisView::unchanged(&stored), &rendered);
        assert_eq!(covered(&segments, &(0..10001)), 10001);
        assert_eq!(
            highlight(&segments, &(10000..10001)),
            [HighlightRange {
                container: 3,
                utf16_start: 10001,
                utf16_end: 10003,
            }]
        );
    }

    #[test]
    fn unaligned_occurrences_keep_readable_html_without_highlights() {
        let mut record = paged_record(1);
        let stored = "a | ".repeat(2000);
        let text = "a".repeat(2000);
        record.blocks[0].html = format!("<p data-c=\"0\">{text}</p>");
        record.sentences[0].segments = align(
            &stored,
            &AnalysisView::unchanged(&stored),
            &characters(&text, 0),
        );
        let frame =
            zstd::bulk::compress(&serde_json::to_vec(&record).expect("JSON"), 1).expect("compress");
        let (_directory, sidecar) = record_fixture(&frame, 1);
        sidecar.verify().expect("verify");
        let (page, occurrence) = sidecar
            .page_at(SentenceId::new(0), 0..1, 1024)
            .expect("readable page");
        assert_eq!(page.html, record.blocks[0].html);
        assert_eq!(occurrence.block, 0);
        assert!(!occurrence.exact);
        assert!(occurrence.ranges.is_empty());
    }

    #[test]
    fn alignment_maps_each_stored_character_to_its_rendered_character() {
        let rendered = characters("前の𝑥と<sup>2</sup>後", 3);
        let segments = align(
            "前の𝑥と2後",
            &AnalysisView::unchanged("前の𝑥と2後"),
            &rendered,
        );
        assert_eq!(
            segments,
            [
                Segment(0, 2, 3, 0, 2),
                Segment(2, 1, 3, 2, 2),
                Segment(3, 1, 3, 4, 1),
                Segment(4, 1, 3, 10, 1),
                Segment(5, 1, 3, 17, 1),
            ]
        );
        assert_eq!(
            highlight(&segments, &(1..3)),
            [
                HighlightRange {
                    container: 3,
                    utf16_start: 1,
                    utf16_end: 2
                },
                HighlightRange {
                    container: 3,
                    utf16_start: 2,
                    utf16_end: 4
                },
            ]
        );
        assert_eq!(covered(&segments, &(0..7)), 6);
    }

    #[hegel::test(test_cases = 200, derandomize = true)]
    fn a_page_stays_within_its_bound_unless_it_is_one_block(tc: hegel::TestCase) {
        use hegel::generators;
        let costs = tc.draw(
            generators::vecs(generators::integers::<usize>().min_value(1).max_value(400))
                .min_size(1)
                .max_size(40),
        );
        let bound = tc.draw(generators::integers::<usize>().max_value(1500));
        let start = tc.draw(generators::integers::<usize>().max_value(costs.len() - 1));
        let selection = match tc.draw(generators::integers::<u8>().max_value(2)) {
            0 => Selection::Around(start),
            1 => Selection::From(start),
            _ => Selection::Before(start + 1),
        };
        let blocks = select_blocks(&costs, selection, bound);
        let used: usize = costs[blocks.clone()].iter().sum();
        assert!(
            used <= bound || blocks.len() == 1,
            "{blocks:?} uses {used} of {bound}"
        );
        assert!(blocks.contains(&start), "{blocks:?} holds block {start}");
        match selection {
            Selection::From(_) => assert_eq!(blocks.start, start),
            Selection::Before(_) => assert_eq!(blocks.end, start + 1),
            Selection::Around(_) => {}
        }
        let grows_forward = !matches!(selection, Selection::Before(_))
            && blocks.end < costs.len()
            && used + costs[blocks.end] <= bound;
        let grows_backward = !matches!(selection, Selection::From(_))
            && blocks.start > 0
            && used + costs[blocks.start - 1] <= bound;
        assert!(!grows_forward && !grows_backward, "{blocks:?} is maximal");
    }

    #[test]
    fn assembled_regions_cost_no_more_than_their_blocks() {
        let mut regions = Regions::default();
        regions.push("outer").expect("region");
        regions.push("inner").expect("region");
        let record = DocumentRecord {
            source_name: "a.md".into(),
            regions,
            blocks: vec![
                BlockRecord {
                    html: "<p>a</p>".into(),
                    regions: vec![0],
                },
                BlockRecord {
                    html: "<p>b</p>".into(),
                    regions: vec![0, 1],
                },
                BlockRecord {
                    html: "<p>c</p>".into(),
                    regions: vec![],
                },
            ],
            container_blocks: Vec::new(),
            sentences: Vec::new(),
        };
        let html = assemble(&record, 0..3);
        assert_eq!(
            html,
            "<div class=\"outer\" data-region=\"0\"><p>a</p><div class=\"inner\" data-region=\"1\"><p>b</p></div></div><p>c</p>"
        );
        let cost: usize = record
            .blocks
            .iter()
            .map(|block| block_cost(&record, block))
            .sum();
        assert!(html.len() <= cost);
    }
}
