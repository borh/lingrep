//! Typed, block-compressed V1 prepared morphology storage.

use crate::sentence_walk::{OrdinalError, OrdinalWalk, Packed, admits, pack, retain_candidates};
#[cfg(feature = "bench-instrumentation")]
use lingrep_core::pipeline_work::{self, Counter};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use lingrep_core::corpus::document_relations::DocumentLinkRequirements;

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::JoinHandle,
};

use compact_str::CompactString;
use lingrep_core::{
    corpus::conllu::{EnhancedGraphObservation, annotations::Annotation},
    execution::{
        BoundSentenceInput, CancellationFlag, EnhancedGraphInput, ExecutionBatch, ExecutionError,
        ExecutionLimits, ExecutionSentence, OversizedSentenceOmissions, SentenceAdmission,
        SentenceBatchSource, TokenizedAdmission,
    },
    spill::TempBudget,
    token_match::{
        AttributeKind, AttributeOrdinal, AttributeProvider, AttributeValueRef, BoundProjection,
        BoundTokenSentence, CharSpan, ProjectedAttributeValue, SchemaAttribute, SentenceSpan,
        SharedScalarBlock, TokenAttributeIndex, TokenInfo, TokenInfoSentence, TokenSchema,
        TokenSequence,
    },
};
use memmap2::{Mmap, MmapOptions};

use crate::{
    AnalysisIdentity, CorpusError, TokenSchemaIdentity, enhanced::EnhancedReader,
    locations::MappedLocations, scratch::BudgetedScratch,
};

const COMPONENT: &str = "tokens.v1.zst";
const MAGIC: &[u8; 8] = b"LINGTOK1";
const BLOCK_MAGIC: &[u8; 8] = b"LGTBLK02";
const SPAN_BLOCK_MAGIC: &[u8; 8] = b"LGTBLK03";
const FOOTER_MAGIC: &[u8; 8] = b"LGTEND01";
pub(crate) const FORMAT_VERSION: u32 = 2;
const HEADER_LEN: u64 = 128;
const FOOTER_LEN: u64 = 48;
const DIRECTORY_ENTRY_LEN: u64 = 80;
const RESIDENT_ENTRY_LEN: u64 = 8;
const BLOCK_HEADER_LEN: u64 = 32;
const SENTENCE_ENTRY_LEN: u64 = 16;
const BLOCK_SENTENCE_LIMIT: usize = 256;
const MAX_BLOCK_RAW_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct DirectoryEntry {
    pub(crate) first_sentence: u64,
    pub(crate) sentence_count: u64,
    file_offset: u64,
    pub(crate) stored_len: u64,
    raw_len: u64,
    token_count: u64,
    checksum: [u8; 32],
}

impl DirectoryEntry {
    fn validate(&self, corpus_sentence_count: u64) -> Result<(), CorpusError> {
        if self.sentence_count > BLOCK_SENTENCE_LIMIT as u64 {
            return Err(invalid("too many sentences in V1 token block"));
        }
        if !(BLOCK_HEADER_LEN..=MAX_BLOCK_RAW_BYTES).contains(&self.raw_len) {
            return Err(invalid("raw length outside V1 block bounds"));
        }
        let end = self.first_sentence.checked_add(self.sentence_count);
        if self.sentence_count == 0 || end.is_none_or(|end| end > corpus_sentence_count) {
            return Err(invalid(
                "V1 token block has an empty or out-of-bounds sentence range",
            ));
        }
        Ok(())
    }
}

/// Writes blocks and sentences in input order even when block encoders
/// finish out of order.
pub(crate) struct TokenWriter {
    schema: TokenSchema,
    /// Shared with every in-flight encoder, which is why it is behind an `Arc`.
    full_projection: Arc<BoundProjection>,
    buffered: Vec<BoundTokenSentence>,
    buffered_upper_bound: u64,
    encoders: rayon::ThreadPool,
    recorder: RecorderHandle,
    postings: Option<crate::postings::PostingsBuilder>,
}

const BLOCK_ENCODERS: std::ops::RangeInclusive<usize> = 4..=8;

fn block_encoders() -> usize {
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    (cpus / 4).clamp(*BLOCK_ENCODERS.start(), *BLOCK_ENCODERS.end())
}

/// One block, encoded, compressed and checksummed, awaiting its turn.
struct EncodedBlock {
    residency: Vec<u64>,
    stored: Vec<u8>,
    raw_len: u64,
    sentence_count: u64,
    token_count: u64,
    checksum: [u8; 32],
}

/// Turns one complete block into the bytes and counts the writer will append.
///
/// Pure in its arguments, which is the whole reason it can run anywhere: it
/// reads no writer state and advances no position. Everything order-dependent
/// — where the bytes land, which sentences they cover — is decided by
/// [`BlockRecorder::write`], on one thread, in order.
fn encode_recorded_block(
    buffered: &[BoundTokenSentence],
    projection: &BoundProjection,
) -> Result<EncodedBlock, CorpusError> {
    let mut residency = Vec::with_capacity(buffered.len());
    for sentence in buffered {
        residency.push(
            u64::try_from(
                sentence
                    .resident_bytes()
                    .map_err(|_| invalid("sentence residency overflow"))?,
            )
            .map_err(|_| invalid("sentence residency exceeds u64"))?,
        );
    }
    let raw = encode_block(buffered, projection)?;
    if raw.len() as u64 > MAX_BLOCK_RAW_BYTES {
        return Err(invalid("encoded block exceeds its raw bound"));
    }
    let stored = zstd::bulk::Compressor::new(5)
        .and_then(|mut compressor| {
            compressor.set_parameter(zstd::zstd_safe::CParameter::HashLog(17))?;
            compressor.compress(&raw)
        })
        .map_err(|error| invalid(format!("block compression failed: {error}")))?;
    Ok(EncodedBlock {
        residency,
        checksum: *blake3::hash(&stored).as_bytes(),
        raw_len: raw.len() as u64,
        sentence_count: buffered.len() as u64,
        token_count: buffered.iter().map(BoundTokenSentence::len).sum::<usize>() as u64,
        stored,
    })
}

/// One block on its way from an encoder to the writer.
type PendingBlock = Receiver<Result<EncodedBlock, CorpusError>>;

/// Owns every append-only output of the token component and advances them one
/// block at a time.
struct BlockRecorder {
    file: File,
    directory: BudgetedScratch,
    residency: BudgetedScratch,
    schema: TokenSchema,
    directory_count: u64,
    sentence_count: u64,
    token_count: u64,
}

impl BlockRecorder {
    /// Appends one encoded block to every output it owns.
    fn write(&mut self, block: EncodedBlock) -> Result<(), CorpusError> {
        for resident in &block.residency {
            self.residency.append(&resident.to_le_bytes())?;
        }
        let entry = DirectoryEntry {
            first_sentence: self.sentence_count,
            sentence_count: block.sentence_count,
            file_offset: self.file.stream_position()?,
            stored_len: block.stored.len() as u64,
            raw_len: block.raw_len,
            token_count: block.token_count,
            checksum: block.checksum,
        };
        self.file.write_all(&block.stored)?;
        self.directory.append(&encode_directory_entry(entry))?;
        self.directory_count += 1;
        self.sentence_count += block.sentence_count;
        self.token_count += block.token_count;
        Ok(())
    }

    /// Writes the directory, the residency table, the footer and the header.
    ///
    /// This runs on the caller's thread after the recorder thread has been
    /// joined, because it needs every block's contribution to be final.
    fn finish(mut self, analysis: AnalysisIdentity) -> Result<(), CorpusError> {
        let directory_offset = self.file.stream_position()?;
        self.directory.sync_all()?;
        self.directory.rewind()?;
        let mut metadata_hash = blake3::Hasher::new();
        copy_table(
            &mut self.directory,
            &mut self.file,
            &mut metadata_hash,
            self.directory_count,
            DIRECTORY_ENTRY_LEN,
        )?;
        let residency_offset = self.file.stream_position()?;
        self.residency.sync_all()?;
        self.residency.rewind()?;
        copy_table(
            &mut self.residency,
            &mut self.file,
            &mut metadata_hash,
            self.sentence_count,
            RESIDENT_ENTRY_LEN,
        )?;
        let metadata_len = self
            .directory_count
            .checked_mul(DIRECTORY_ENTRY_LEN)
            .and_then(|bytes| bytes.checked_add(self.sentence_count * RESIDENT_ENTRY_LEN))
            .ok_or_else(|| invalid("metadata length overflow"))?;
        let mut footer = Vec::with_capacity(FOOTER_LEN as usize);
        footer.extend_from_slice(&metadata_len.to_le_bytes());
        footer.extend_from_slice(metadata_hash.finalize().as_bytes());
        footer.extend_from_slice(FOOTER_MAGIC);
        self.file.write_all(&footer)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&encode_header(
            analysis,
            &self.schema,
            self.sentence_count,
            self.token_count,
            self.directory_count,
            directory_offset,
            residency_offset,
        )?)?;
        self.file.sync_all()?;
        Ok(())
    }
}

fn copy_table(
    scratch: &mut BudgetedScratch,
    file: &mut File,
    hash: &mut blake3::Hasher,
    entries: u64,
    entry_len: u64,
) -> Result<(), CorpusError> {
    let mut remaining = entries
        .checked_mul(entry_len)
        .ok_or_else(|| invalid("metadata length overflow"))?;
    let mut buffer = vec![0_u8; 64 * 1024];
    while remaining > 0 {
        let take = usize::try_from(remaining).map_or(buffer.len(), |left| left.min(buffer.len()));
        scratch.read_exact(&mut buffer[..take])?;
        file.write_all(&buffer[..take])?;
        hash.update(&buffer[..take]);
        remaining -= take as u64;
    }
    Ok(())
}

/// The caller's end of the recorder thread.
///
/// A recording failure ends the thread, which disconnects the channel, so the
/// next send fails. That is the only failure path: [`Self::send`] answers a
/// disconnect by joining, which surfaces the error the recorder actually hit
/// rather than a channel-shaped stand-in. No error is shared through a lock,
/// because the thread's own return value already carries exactly one.
struct RecorderHandle {
    blocks: Option<SyncSender<PendingBlock>>,
    thread: Option<JoinHandle<Result<BlockRecorder, CorpusError>>>,
}

impl RecorderHandle {
    fn spawn(recorder: BlockRecorder, queue_depth: usize) -> Self {
        let (blocks, jobs) = sync_channel::<PendingBlock>(queue_depth);
        let thread = std::thread::Builder::new()
            .name("lingrep-block-recorder".into())
            .spawn(move || {
                let mut recorder = recorder;
                // Ordering is still inherent. The queue is FIFO and each entry
                // is that block's own result channel, so waiting on the front
                // one *is* waiting for the next block in sequence — there is no
                // reorder buffer and no sequence number to get wrong.
                for pending in jobs {
                    let encoded = pending
                        .recv()
                        .map_err(|_| invalid("a block encoder ended without reporting"))?;
                    recorder.write(encoded?)?;
                }
                Ok(recorder)
            })
            .expect("the block recorder thread must start");
        Self {
            blocks: Some(blocks),
            thread: Some(thread),
        }
    }

    fn send(&mut self, block: PendingBlock) -> Result<(), CorpusError> {
        let sender = self
            .blocks
            .as_ref()
            .ok_or_else(|| invalid("block recorder is already finished"))?;
        if sender.send(block).is_err() {
            // Disconnected means the recorder returned; join to learn why.
            self.join()?;
            return Err(invalid("block recorder stopped without reporting an error"));
        }
        Ok(())
    }

    fn join(&mut self) -> Result<BlockRecorder, CorpusError> {
        drop(self.blocks.take());
        self.thread
            .take()
            .ok_or_else(|| invalid("block recorder is already joined"))?
            .join()
            .map_err(|_| invalid("block recorder thread panicked"))?
    }
}

impl Drop for RecorderHandle {
    /// A `TokenWriter` dropped without `finish` — a cancelled or failed build —
    /// must not leave the recorder thread holding the staging file. Dropping
    /// the sender ends its loop; the join discards whatever it returns, because
    /// the build that would have reported it is already over.
    fn drop(&mut self) {
        drop(self.blocks.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl TokenWriter {
    pub(crate) fn create_indexed(
        path: &Path,
        schema: TokenSchema,
        temp_budget: Arc<TempBudget>,
    ) -> Result<Self, CorpusError> {
        let mut writer = Self::create(path, schema, Arc::clone(&temp_budget))?;
        writer.postings =
            crate::postings::PostingsBuilder::new(&writer.full_projection, temp_budget)?;
        Ok(writer)
    }

    pub(crate) fn create(
        path: &Path,
        schema: TokenSchema,
        temp_budget: Arc<TempBudget>,
    ) -> Result<Self, CorpusError> {
        let full_projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .map_err(|error| invalid(format!("stored schema cannot bind itself: {error}")))?;
        let directory =
            BudgetedScratch::create(&scratch_path(path, ".directory.scratch"), &temp_budget)?;
        let residency =
            BudgetedScratch::create(&scratch_path(path, ".residency.scratch"), &temp_budget)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    CorpusError::DestinationExists {
                        path: path.to_path_buf(),
                    }
                } else {
                    CorpusError::Io(error)
                }
            })?;
        file.write_all(&vec![0; HEADER_LEN as usize])?;
        let schema_bytes = encode_schema(&schema)?;
        file.write_all(&schema_bytes)?;
        let encoder_count = block_encoders();
        let encoders = rayon::ThreadPoolBuilder::new()
            .num_threads(encoder_count)
            .thread_name(|index| format!("lingrep-block-encode-{index}"))
            .build()
            .map_err(|error| invalid(format!("block encoder pool: {error}")))?;
        Ok(Self {
            schema: schema.clone(),
            full_projection: Arc::new(full_projection),
            buffered: Vec::with_capacity(BLOCK_SENTENCE_LIMIT),
            buffered_upper_bound: BLOCK_HEADER_LEN,
            postings: None,
            encoders,
            recorder: RecorderHandle::spawn(
                BlockRecorder {
                    file,
                    directory,
                    residency,
                    schema,
                    directory_count: 0,
                    sentence_count: 0,
                    token_count: 0,
                },
                encoder_count,
            ),
        })
    }

    /// Takes the sentence by value because it is buffered until the block
    /// flushes and every caller already owns it; borrowing would require a deep
    /// clone.
    pub(crate) fn push_bound_sentence(
        &mut self,
        sentence: BoundTokenSentence,
    ) -> Result<(), CorpusError> {
        if sentence.schema_digest() != self.schema.digest()
            || sentence.width() != self.full_projection.len()
        {
            return Err(invalid(
                "sentence does not carry the complete stored schema",
            ));
        }
        let upper = encoded_sentence_upper_bound(&sentence, &self.full_projection)?;
        if BLOCK_HEADER_LEN
            .checked_add(upper)
            .is_none_or(|size| size > MAX_BLOCK_RAW_BYTES)
        {
            return Err(CorpusError::TokenBlockCapacity {
                minimum: BLOCK_HEADER_LEN.saturating_add(upper),
                limit: MAX_BLOCK_RAW_BYTES,
            });
        }
        if self
            .buffered_upper_bound
            .checked_add(upper)
            .is_none_or(|size| size > MAX_BLOCK_RAW_BYTES)
        {
            self.flush_block()?;
        }
        self.buffered_upper_bound = self
            .buffered_upper_bound
            .checked_add(upper)
            .ok_or_else(|| invalid("block-size accounting overflow"))?;
        if let Some(postings) = self.postings.as_mut() {
            postings.push(&sentence)?;
        }
        self.buffered.push(sentence);
        if self.buffered.len() == BLOCK_SENTENCE_LIMIT {
            self.flush_block()?;
        }
        Ok(())
    }

    pub fn push_sentence(&mut self, tokens: &[TokenInfo]) -> Result<(), CorpusError> {
        let sentence = BoundTokenSentence::project(&self.full_projection, tokens)
            .map_err(|_| invalid("physical token row cannot project into the stored schema"))?;
        self.push_bound_sentence(sentence)
    }

    pub(crate) fn finish(
        mut self,
        analysis: AnalysisIdentity,
    ) -> Result<(Option<crate::postings::PostingsBuilder>, rayon::ThreadPool), CorpusError> {
        self.flush_block()?;
        self.recorder.join()?.finish(analysis)?;
        Ok((self.postings.take(), self.encoders))
    }

    /// Hands the buffered block to the recorder. Returns as soon as the queue
    /// accepts it, which is the whole point; the error a previous block hit
    /// arrives here rather than at the block that caused it.
    fn flush_block(&mut self) -> Result<(), CorpusError> {
        if self.buffered.is_empty() {
            return Ok(());
        }
        let block = std::mem::replace(&mut self.buffered, Vec::with_capacity(BLOCK_SENTENCE_LIMIT));
        self.buffered_upper_bound = BLOCK_HEADER_LEN;
        let (encoded, pending) = sync_channel(1);
        let projection = Arc::clone(&self.full_projection);
        self.encoders.spawn(move || {
            // A closed receiver means the writer is already gone, which the
            // caller learns from its own send below.
            let _ = encoded.send(encode_recorded_block(&block, &projection));
        });
        self.recorder.send(pending)
    }
}

pub(crate) struct TokenReader {
    _path: PathBuf,
    map: Mmap,
    schema: TokenSchema,
    directory_offset: u64,
    residency_offset: u64,
    block_count: u64,
    sentence_count: u64,
    token_count: u64,
    decoded_blocks: AtomicUsize,
    decoded_sentences: AtomicUsize,
    verified_blocks: AtomicUsize,
}

struct BlockSelection {
    entry: DirectoryEntry,
    locals: Vec<usize>,
    start: usize,
}

impl BlockSelection {
    fn range(&self) -> std::ops::Range<usize> {
        self.start..self.start + self.locals.len()
    }
}

impl TokenReader {
    pub(crate) fn open(
        path: &Path,
        expected_analysis: &AnalysisIdentity,
        expected_schema: &TokenSchemaIdentity,
    ) -> Result<Self, CorpusError> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        if len < HEADER_LEN + FOOTER_LEN {
            return Err(truncated(len));
        }
        // SAFETY: The corpus contract requires immutable component bytes for this mapping's lifetime.
        let map = unsafe { MmapOptions::new().map(&file)? };
        if slice(&map, 0, 8)? != MAGIC {
            return Err(invalid("wrong V1 token magic"));
        }
        let version = read_u32(&map, 8)?;
        if version != FORMAT_VERSION {
            return Err(CorpusError::UnsupportedSchema {
                component: COMPONENT,
                version,
            });
        }
        if read_u32(&map, 12)? != HEADER_LEN as u32 {
            return Err(invalid("wrong V1 header length"));
        }
        let attribute_count = read_u32(&map, 16)? as usize;
        let schema_len = read_u32(&map, 20)? as u64;
        let analysis = AnalysisIdentity::from_bytes(read_array(&map, 24)?);
        if &analysis != expected_analysis {
            return Err(CorpusError::AnalysisIdentityMismatch {
                component: COMPONENT,
            });
        }
        let recorded_schema = TokenSchemaIdentity::from_bytes(read_array(&map, 56)?);
        if &recorded_schema != expected_schema {
            return Err(CorpusError::VerificationMismatch {
                component: COMPONENT,
                sentence_ordinal: None,
                message: "token schema identity differs from the manifest".into(),
            });
        }
        let schema = decode_schema(slice(&map, HEADER_LEN, schema_len)?)?;
        if schema.attributes().len() != attribute_count
            || schema.digest().as_bytes() != expected_schema.as_bytes()
        {
            return Err(invalid("stored schema bytes differ from their identity"));
        }
        let sentence_count = read_u64(&map, 88)?;
        let token_count = read_u64(&map, 96)?;
        let block_count = read_u64(&map, 104)?;
        let directory_offset = read_u64(&map, 112)?;
        let residency_offset = read_u64(&map, 120)?;
        let footer_offset = len - FOOTER_LEN;
        let footer = slice(&map, footer_offset, FOOTER_LEN)?;
        if &footer[40..] != FOOTER_MAGIC {
            return Err(invalid("wrong V1 footer magic"));
        }
        let directory_len = block_count
            .checked_mul(DIRECTORY_ENTRY_LEN)
            .ok_or_else(|| invalid("directory length overflow"))?;
        let residency_len = sentence_count
            .checked_mul(RESIDENT_ENTRY_LEN)
            .ok_or_else(|| invalid("residency length overflow"))?;
        if directory_offset < HEADER_LEN + schema_len
            || directory_offset.checked_add(directory_len) != Some(residency_offset)
            || residency_offset.checked_add(residency_len) != Some(footer_offset)
            || read_u64(footer, 0)? != directory_len + residency_len
        {
            return Err(invalid("invalid V1 directory bounds"));
        }
        let metadata = slice(&map, directory_offset, directory_len + residency_len)?;
        if blake3::hash(metadata).as_bytes() != &footer[8..40] {
            return Err(invalid("V1 directory checksum mismatch"));
        }
        Ok(Self {
            _path: path.to_path_buf(),
            map,
            schema,
            directory_offset,
            residency_offset,
            block_count,
            sentence_count,
            token_count,
            decoded_blocks: AtomicUsize::new(0),
            decoded_sentences: AtomicUsize::new(0),
            verified_blocks: AtomicUsize::new(0),
        })
    }

    pub fn sentence_count(&self) -> u64 {
        self.sentence_count
    }
    pub fn token_count(&self) -> u64 {
        self.token_count
    }
    pub fn decoded_block_count(&self) -> usize {
        self.decoded_blocks.load(Ordering::Relaxed)
    }
    pub fn decoded_sentence_count(&self) -> usize {
        self.decoded_sentences.load(Ordering::Relaxed)
    }
    pub fn verified_block_count(&self) -> usize {
        self.verified_blocks.load(Ordering::Relaxed)
    }

    pub(crate) fn schema(&self) -> &TokenSchema {
        &self.schema
    }

    fn projection_for_physical(
        &self,
        attributes: &[TokenAttributeIndex],
    ) -> Result<BoundProjection, CorpusError> {
        self.schema
            .bind_projection(
                attributes
                    .iter()
                    .copied()
                    .map(lingrep_core::token_match::AttributeKey::from),
            )
            .map_err(|error| invalid(format!("requested projection is unavailable: {error}")))
    }

    fn resident_size(&self, ordinal: u64) -> Result<usize, CorpusError> {
        if ordinal >= self.sentence_count {
            return Err(invalid("sentence ordinal is outside the V1 component"));
        }
        usize::try_from(read_u64(&self.map, self.residency_offset + ordinal * 8)?)
            .map_err(|_| invalid("resident size exceeds usize"))
    }

    fn directory_entry(&self, index: u64) -> Result<DirectoryEntry, CorpusError> {
        if index >= self.block_count {
            return Err(invalid("block index is outside the V1 directory"));
        }
        let entry = decode_directory_entry(slice(
            &self.map,
            self.directory_offset + index * DIRECTORY_ENTRY_LEN,
            DIRECTORY_ENTRY_LEN,
        )?)?;
        entry.validate(self.sentence_count)?;
        Ok(entry)
    }

    pub(crate) fn block_for_sentence(
        &self,
        ordinal: u64,
    ) -> Result<(u64, DirectoryEntry), CorpusError> {
        if ordinal >= self.sentence_count {
            return Err(invalid("sentence ordinal is outside the V1 component"));
        }
        let mut low = 0;
        let mut high = self.block_count;
        while low < high {
            let middle = low + (high - low) / 2;
            if self.directory_entry(middle)?.first_sentence <= ordinal {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let index = low.checked_sub(1).ok_or_else(|| invalid("directory gap"))?;
        let entry = self.directory_entry(index)?;
        if ordinal >= entry.first_sentence + entry.sentence_count {
            return Err(invalid("directory gap"));
        }
        Ok((index, entry))
    }

    fn load_block(&self, entry: DirectoryEntry) -> Result<Vec<u8>, CorpusError> {
        let stored = slice(&self.map, entry.file_offset, entry.stored_len)?;
        if blake3::hash(stored).as_bytes() != &entry.checksum {
            return Err(CorpusError::VerificationMismatch {
                component: COMPONENT,
                sentence_ordinal: Some(entry.first_sentence),
                message: "V1 block checksum mismatch".into(),
            });
        }
        let raw = zstd::bulk::decompress(
            stored,
            usize::try_from(entry.raw_len)
                .map_err(|_| invalid("raw block length exceeds usize"))?,
        )
        .map_err(|error| invalid(format!("block decompression failed: {error}")))?;
        if raw.len() as u64 != entry.raw_len {
            return Err(invalid("decompressed block length mismatch"));
        }
        self.decoded_blocks.fetch_add(1, Ordering::Relaxed);
        Ok(raw)
    }

    fn sentence_attributes_bounded(
        &self,
        ordinal: u64,
        limit: usize,
    ) -> Result<Option<BoundTokenSentence>, CorpusError> {
        if self.resident_size(ordinal)? > limit {
            return Ok(None);
        }
        let projection = self
            .schema
            .bind_projection(self.schema.keys().iter().cloned())
            .map_err(|error| invalid(error.to_string()))?;
        Ok(self
            .decode_bound_ordinals(&[ordinal], &projection, true, None)?
            .pop())
    }

    pub(crate) fn decode_bound_ordinals(
        &self,
        ordinals: &[u64],
        projection: &BoundProjection,
        char_offsets: bool,
        pool: Option<&rayon::ThreadPool>,
    ) -> Result<Vec<BoundTokenSentence>, CorpusError> {
        if projection.schema_digest() != self.schema.digest() {
            return Err(invalid("requested projection belongs to another schema"));
        }
        let plan = BlockProjection::bind(&self.schema, Cow::Borrowed(projection), false)?;
        self.decode_bound_ordinals_reusing(ordinals, &plan, char_offsets, pool, None, None)
    }

    fn plan_blocks(
        &self,
        ordinals: &[u64],
        mut enqueue: impl FnMut(BlockSelection),
    ) -> Result<(), OrdinalError> {
        let mut cursor = 0;
        while cursor < ordinals.len() {
            let start = cursor;
            let first = ordinals[start];
            let (_, entry) = self
                .block_for_sentence(first)
                .map_err(|error| (first, error))?;
            let end = entry.first_sentence + entry.sentence_count;
            while cursor < ordinals.len() && ordinals[cursor] < end {
                if ordinals[cursor] < entry.first_sentence {
                    return Err((
                        ordinals[cursor],
                        invalid("sentence ordinals must be nondecreasing"),
                    ));
                }
                cursor += 1;
            }
            let locals = ordinals[start..cursor]
                .iter()
                .map(|ordinal| {
                    usize::try_from(*ordinal - entry.first_sentence)
                        .map_err(|_| (first, invalid("block-local sentence ordinal exceeds usize")))
                })
                .collect::<Result<Vec<_>, OrdinalError>>()?;
            enqueue(BlockSelection {
                entry,
                locals,
                start,
            });
        }
        Ok(())
    }

    fn decode_selection(
        &self,
        block: BlockSelection,
        plan: &BlockProjection<'_>,
        char_offsets: bool,
        graphs: Option<&[EnhancedGraphObservation]>,
        cached: Option<Box<LoadedBlock>>,
        keep: bool,
    ) -> Result<(Vec<BoundTokenSentence>, Option<Box<LoadedBlock>>), CorpusError> {
        let entry = block.entry;
        let keep = keep && (block.locals[block.locals.len() - 1] as u64 + 1) < entry.sentence_count;
        let decode = |tables: &DecodedTables<'_>, read: BlockRead<'_>| {
            decode_rows(
                tables,
                plan,
                &block.locals,
                char_offsets,
                read,
                graphs.map(|g| &g[block.range()]),
            )
        };
        if let Some(loaded) = cached.filter(|b| b.first_sentence == entry.first_sentence) {
            let sentences = decode(loaded.tables.get(), BlockRead::Reuse(&loaded.index))?;
            return Ok((sentences, keep.then_some(loaded)));
        }
        let tables = yoke::Yoke::<DecodedTables<'static>, _>::try_attach_to_cart(
            self.load_block(entry)?,
            |raw| DecodedTables::read(raw, entry, plan.stored.len()),
        )?;
        let mut index = keep.then(|| vec![SentenceOffsets::default(); tables.get().ranges.len()]);
        let read = index
            .as_deref_mut()
            .map_or(BlockRead::Once(None), BlockRead::Build);
        let sentences = decode(tables.get(), read)?;
        let loaded = index.map(|index| {
            Box::new(LoadedBlock {
                first_sentence: entry.first_sentence,
                tables,
                index,
            })
        });
        Ok((sentences, loaded))
    }

    /// Decodes physical columns into a compatible logical projection and
    /// keeps a partially read block in `last` for the next batch.
    fn decode_bound_ordinals_reusing(
        &self,
        ordinals: &[u64],
        plan: &BlockProjection<'_>,
        char_offsets: bool,
        pool: Option<&rayon::ThreadPool>,
        mut last: Option<&mut Option<Box<LoadedBlock>>>,
        graphs: Option<&[EnhancedGraphObservation]>,
    ) -> Result<Vec<BoundTokenSentence>, CorpusError> {
        if graphs.is_some_and(|g| g.len() != ordinals.len()) {
            return Err(invalid(
                "graph observation count differs from sentence selection",
            ));
        }
        if !plan.compatible || plan.graph_column.is_some() != graphs.is_some() {
            return Err(invalid("logical projection reconstruction failed"));
        }
        let mut blocks = Vec::new();
        self.plan_blocks(ordinals, |block| blocks.push(block))
            .map_err(|(_, error)| error)?;
        let retain = last.is_some();
        let mut incoming = last.as_deref_mut().and_then(Option::take);
        let block_count = blocks.len();
        let decode = |(block, cached, keep)| {
            self.decode_selection(block, plan, char_offsets, graphs, cached, keep)
        };
        let work = blocks
            .into_iter()
            .enumerate()
            .map(|(i, block)| (block, incoming.take(), retain && i + 1 == block_count));
        let decoded = match pool.filter(|_| block_count > 1) {
            Some(pool) => {
                let work = work.collect::<Vec<_>>();
                pool.install(|| work.into_par_iter().map(decode).collect::<Vec<_>>())
            }
            None => work.map(decode).collect(),
        };
        let mut output = Vec::with_capacity(ordinals.len());
        for block in decoded {
            let (sentences, loaded) = block?;
            output.extend(sentences);
            if let Some(slot) = last.as_deref_mut() {
                *slot = loaded;
            }
        }
        self.decoded_sentences
            .fetch_add(output.len(), Ordering::Relaxed);
        Ok(output)
    }

    pub fn decode_sentences_with_attributes(
        &self,
        pool: &rayon::ThreadPool,
        sentence_indices: &[u64],
        attributes: &[TokenAttributeIndex],
    ) -> Result<Vec<Option<TokenInfoSentence>>, CorpusError> {
        let projection = self.projection_for_physical(attributes)?;
        let mut positions = (0..sentence_indices.len())
            .filter(|&i| sentence_indices[i] < self.sentence_count)
            .collect::<Vec<_>>();
        positions.sort_unstable_by_key(|&i| sentence_indices[i]);
        let groups = || positions.chunk_by(|&a, &b| sentence_indices[a] == sentence_indices[b]);
        let ordinals = groups()
            .map(|group| sentence_indices[group[0]])
            .collect::<Vec<_>>();
        let decoded = self.decode_bound_ordinals(&ordinals, &projection, true, Some(pool))?;
        let columns = projection
            .keys()
            .iter()
            .zip(0u8..)
            .filter_map(|(key, ordinal)| {
                let attribute = TokenAttributeIndex::from_attribute_key(key)?;
                Some((AttributeOrdinal::new(ordinal), attribute))
            })
            .collect::<Vec<_>>();
        let mut output = vec![None; sentence_indices.len()];
        for (group, sentence) in groups().zip(decoded) {
            let row = bound_to_physical(&sentence, &columns)?;
            for &duplicate in &group[1..] {
                output[duplicate] = Some(row.clone());
            }
            output[group[0]] = Some(row);
        }
        Ok(output)
    }

    fn stored_projection(
        &self,
        keys: &[lingrep_core::token_match::AttributeKey],
    ) -> Result<BlockProjection<'static>, CorpusError> {
        let projection = self
            .schema
            .bind_projection(keys.iter().cloned())
            .map_err(|error| invalid(error.to_string()))?;
        BlockProjection::bind(&self.schema, Cow::Owned(projection), false)
    }

    fn decode_whole_block(
        &self,
        entry: DirectoryEntry,
        plan: &BlockProjection<'_>,
    ) -> Result<Vec<BoundTokenSentence>, CorpusError> {
        let raw = self.load_block(entry)?;
        let locals = (0..entry.sentence_count as usize).collect::<Vec<_>>();
        decode_block(&raw, entry, plan, &locals, false, None)
    }

    pub fn verify_integrity(&self) -> Result<(), CorpusError> {
        // Every stored ID and character offset is checked even without output
        // columns. Select every sentence so its spans are also validated.
        let plan = self.stored_projection(&[])?;
        let mut next_sentence = 0;
        let mut tokens = 0_u64;
        for index in 0..self.block_count {
            let entry = self.directory_entry(index)?;
            if entry.first_sentence != next_sentence {
                return Err(invalid("non-contiguous V1 directory"));
            }
            self.decode_whole_block(entry, &plan)?;
            next_sentence += entry.sentence_count;
            tokens = tokens
                .checked_add(entry.token_count)
                .ok_or_else(|| invalid("token count exceeds u64"))?;
            self.verified_blocks.fetch_add(1, Ordering::Relaxed);
        }
        if next_sentence != self.sentence_count || tokens != self.token_count {
            return Err(invalid("V1 directory totals differ from the header"));
        }
        Ok(())
    }
}

/// Immutable random-access reader over a prepared artifact's compressed V1 token blocks.
pub struct PreparedTokenReader {
    reader: TokenReader,
    sentence_ranges: Option<(u64, Vec<Range<usize>>)>,
}

#[derive(Debug, Default)]
pub struct SpanKindCounts {
    pub kinds: BTreeMap<String, u64>,
    pub unlisted_spans: u64,
}

impl PreparedTokenReader {
    /// Counts the first 256 span kinds after the cursor in lexical order.
    /// Decodes one block at a time and counts spans belonging to later kinds.
    pub fn span_kind_counts(
        &self,
        after: Option<&str>,
        cancel: &CancellationFlag,
    ) -> Result<Option<SpanKindCounts>, CorpusError> {
        const MAX_KINDS: usize = 256;
        let plan = self.reader.stored_projection(&[])?;
        let mut page = SpanKindCounts::default();
        for block in 0..self.reader.block_count {
            if cancel.is_cancelled() {
                return Ok(None);
            }
            let block = self.reader.directory_entry(block)?;
            let sentences = self.reader.decode_whole_block(block, &plan)?;
            self.reader
                .decoded_sentences
                .fetch_add(sentences.len(), Ordering::Relaxed);
            for sentence in sentences {
                for span in sentence.spans() {
                    if after.is_some_and(|after| span.kind.as_str() <= after) {
                        continue;
                    }
                    if let Some(count) = page.kinds.get_mut(&span.kind) {
                        *count += 1;
                        continue;
                    }
                    if page.kinds.len() == MAX_KINDS {
                        if page
                            .kinds
                            .last_key_value()
                            .is_some_and(|(last, _)| span.kind > *last)
                        {
                            page.unlisted_spans += 1;
                            continue;
                        }
                        if let Some((_, count)) = page.kinds.pop_last() {
                            page.unlisted_spans += count;
                        }
                    }
                    page.kinds.insert(span.kind.clone(), 1);
                }
            }
        }
        Ok(Some(page))
    }

    pub(crate) fn new(reader: TokenReader) -> Self {
        Self {
            reader,
            sentence_ranges: None,
        }
    }

    /// Counts stored tokens over a half-open range of corpus sentence ordinals.
    pub fn count_tokens_in_sentences(
        &mut self,
        mut sentences: Range<u64>,
    ) -> Result<u64, CorpusError> {
        if sentences.start > sentences.end || sentences.end > self.sentence_count() {
            return Err(invalid("sentence range is outside the V1 component"));
        }
        let mut total = 0_u64;
        while sentences.start < sentences.end {
            let (_, entry) = self.reader.block_for_sentence(sentences.start)?;
            let block_end = entry.first_sentence + entry.sentence_count;
            let end = sentences.end.min(block_end);
            let count = if sentences.start == entry.first_sentence && end == block_end {
                entry.token_count
            } else {
                if self
                    .sentence_ranges
                    .as_ref()
                    .is_none_or(|(first, _)| *first != entry.first_sentence)
                {
                    let raw = self.reader.load_block(entry)?;
                    let tables = block_tables(&raw, entry, self.reader.schema.attributes().len())?;
                    self.sentence_ranges =
                        Some((entry.first_sentence, sentence_token_ranges(&tables, entry)?));
                }
                let (_, ranges) = self
                    .sentence_ranges
                    .as_ref()
                    .expect("loaded sentence ranges");
                let first = (sentences.start - entry.first_sentence) as usize;
                let last = (end - entry.first_sentence - 1) as usize;
                (ranges[last].end - ranges[first].start) as u64
            };
            total = total
                .checked_add(count)
                .ok_or_else(|| invalid("token count exceeds u64"))?;
            sentences.start = end;
        }
        Ok(total)
    }

    pub fn sentence_count(&self) -> u64 {
        self.reader.sentence_count()
    }

    pub fn token_count(&self) -> u64 {
        self.reader.token_count()
    }

    pub fn decoded_block_count(&self) -> usize {
        self.reader.decoded_block_count()
    }

    pub fn decoded_sentence_count(&self) -> usize {
        self.reader.decoded_sentence_count()
    }

    pub fn verified_block_count(&self) -> usize {
        self.reader.verified_block_count()
    }

    pub fn decode_sentences_with_attributes(
        &self,
        pool: &rayon::ThreadPool,
        sentence_indices: &[u64],
        attributes: &[TokenAttributeIndex],
    ) -> Result<Vec<Option<TokenInfoSentence>>, CorpusError> {
        self.reader
            .decode_sentences_with_attributes(pool, sentence_indices, attributes)
    }

    /// Decode only display text and character offsets for strictly increasing,
    /// in-range sentence ordinals. Each returned sentence keeps its source order.
    pub fn decode_display_sentences(
        &self,
        pool: &rayon::ThreadPool,
        ordinals: &[u64],
    ) -> Result<Vec<BoundTokenSentence>, CorpusError> {
        if ordinals.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(invalid(
                "display sentence ordinals must be strictly increasing",
            ));
        }
        let keys = lingrep_core::token_match::display_surface_attributes(&self.reader.schema);
        let plan = self.reader.stored_projection(&keys)?;
        self.reader
            .decode_bound_ordinals_reusing(ordinals, &plan, true, Some(pool), None, None)
    }

    pub fn decode_sentences(
        &self,
        pool: &rayon::ThreadPool,
        sentence_indices: &[u64],
    ) -> Result<Vec<Option<TokenInfoSentence>>, CorpusError> {
        let attributes = TokenAttributeIndex::ALL
            .into_iter()
            .filter(|attribute| self.reader.schema.keys().contains(&(*attribute).into()))
            .collect::<Vec<_>>();
        self.decode_sentences_with_attributes(pool, sentence_indices, &attributes)
    }

    /// Reads one complete schema projection, returning `None` before decoding
    /// when the recorded sentence residency exceeds `limit`.
    pub fn sentence_attributes_bounded(
        &self,
        ordinal: u64,
        limit: usize,
    ) -> Result<Option<BoundTokenSentence>, CorpusError> {
        self.reader.sentence_attributes_bounded(ordinal, limit)
    }

    pub fn visit_word_projection(
        &self,
        keys: &[lingrep_core::token_match::AttributeKey],
        mut visit: impl FnMut(&BoundTokenSentence) -> Result<(), CorpusError>,
    ) -> Result<(), CorpusError> {
        let plan = self.reader.stored_projection(keys)?;
        for index in 0..self.reader.block_count {
            let entry = self.reader.directory_entry(index)?;
            for sentence in self.reader.decode_whole_block(entry, &plan)? {
                visit(&sentence)?;
            }
        }
        Ok(())
    }

    pub fn sentence_projection_bounded(
        &self,
        ordinal: u64,
        attributes: &[lingrep_core::token_match::AttributeKey],
        limit: usize,
    ) -> Result<Option<BoundTokenSentence>, CorpusError> {
        let plan = self.reader.stored_projection(attributes)?;
        let (_, entry) = self.reader.block_for_sentence(ordinal)?;
        let local = usize::try_from(ordinal - entry.first_sentence)
            .map_err(|_| invalid("block-local sentence ordinal exceeds usize"))?;
        let raw = self.reader.load_block(entry)?;
        let sentence = decode_block(&raw, entry, &plan, &[local], true, Some(limit))?.pop();
        match sentence {
            Some(sentence)
                if sentence
                    .resident_bytes()
                    .map_err(|error| invalid(error.to_string()))?
                    <= limit =>
            {
                Ok(Some(sentence))
            }
            _ => Ok(None),
        }
    }

    /// Reads a sentence's words as text that joins into the sentence: each
    /// token's `surface` where it has one, else its `text`, preceded by a
    /// space where [`lingrep_core::token_match::display_space_before`] reports
    /// one. Returns `None` before token projection
    /// when recorded residency exceeds `limit`, or when the joined text exceeds
    /// it, or when written forms are unavailable. Token-block decompression
    /// retains its existing fixed scratch bound.
    pub fn sentence_words_bounded(
        &self,
        ordinal: u64,
        limit: usize,
    ) -> Result<Option<Vec<String>>, CorpusError> {
        if self.reader.resident_size(ordinal)? > limit {
            return Ok(None);
        }
        let keys = lingrep_core::token_match::display_surface_attributes(&self.reader.schema);
        if keys.is_empty() {
            return Ok(None);
        }
        let projection = self
            .reader
            .schema
            .bind_projection(keys)
            .map_err(|error| invalid(error.to_string()))?;
        let sentences = self
            .reader
            .decode_bound_ordinals(&[ordinal], &projection, true, None)?;
        let Some(sentence) = sentences.first() else {
            return Err(invalid("sentence is missing"));
        };
        let mut bytes = 0usize;
        let mut words = Vec::with_capacity(sentence.len());
        for index in 0..sentence.len() {
            let Some(text) = lingrep_core::token_match::display_surface(sentence, index) else {
                return Ok(None);
            };
            let space = lingrep_core::token_match::display_space_before(sentence, index);
            bytes = bytes.saturating_add(text.len() + usize::from(space));
            if bytes > limit {
                return Ok(None);
            }
            words.push(if space {
                format!(" {text}")
            } else {
                text.to_owned()
            });
        }
        Ok(Some(words))
    }
}

/// One decoded token block belonging to one logical batch within a parallel
/// wave, handed to a worker-local closure on the same thread that decoded it.
pub struct PreparedBlock {
    pub batch_index: usize,
    pub locations: Vec<crate::SentenceLocation>,
    pub sentences: Vec<BoundTokenSentence>,
    pub charges: Vec<usize>,
}

/// One logical batch's worker-local block results returned in corpus order by
/// [`PreparedSentenceSource::run_block_wave`].
pub struct PreparedWaveBatch<T> {
    pub charged_bytes: usize,
    /// Largest charge reported together by the equivalent execution partitions.
    pub peak_partition_bytes: usize,
    pub sentence_count: usize,
    pub blocks: Vec<T>,
}

/// One decompressed, checksum-verified and fully scanned block, the corpus
/// ordinal of its first sentence, and the record offsets that scan found.
struct LoadedBlock {
    first_sentence: u64,
    tables: yoke::Yoke<DecodedTables<'static>, Vec<u8>>,
    index: Vec<SentenceOffsets>,
}

pub struct PreparedSentenceSource {
    reader: TokenReader,
    decode_pool: Option<Arc<rayon::ThreadPool>>,
    /// The block the previous batch decoded last, so a walk that takes fewer
    /// sentences per batch than a block holds loads each block once.
    last_block: Option<Box<LoadedBlock>>,
    logical_pending: usize,
    enhanced: Option<Arc<EnhancedReader>>,
    locations: MappedLocations,
    projection: Box<BlockProjection<'static>>,
    block_compatible: bool,
    walk: OrdinalWalk,
    terminal_failure: Option<String>,
    admission: SentenceAdmission,
    excluded_sentences: Option<Arc<roaring::RoaringTreemap>>,
    cancel: Option<CancellationFlag>,
    tokenized_admission: TokenizedAdmission,
    oversized_omissions: Option<OversizedSentenceOmissions>,
    source_metadata: Option<lingrep_core::corpus::SourceMetadataProjection>,
    document_links: Option<(DocumentLinkRequirements, PreparedProvenanceLookup)>,
    provenance: Option<Arc<crate::BlockingProvenance>>,
    lookaround_divisions: Option<(Box<[compact_str::CompactString]>, PreparedProvenanceLookup)>,
    char_offsets: bool,
    pub(crate) candidates: Option<crate::postings::Candidates>,
    sentences_proven_absent: u64,
    admitted_documents: u64,
    last_admitted_document: Option<u64>,
    proven_absent_documents: Vec<u64>,
}

pub(crate) enum PreparedProvenanceLookup {
    Blocking(Arc<crate::BlockingProvenance>),
    Shared {
        view: Arc<crate::ProvenanceView>,
        runtime: tokio::runtime::Handle,
    },
}

impl PreparedSentenceSource {
    pub(crate) fn new_bound_deferred(
        reader: TokenReader,
        enhanced: Option<Arc<EnhancedReader>>,
        locations: MappedLocations,
        logical_schema: &TokenSchema,
        logical: &BoundProjection,
    ) -> Result<Self, CorpusError> {
        if logical.schema_digest() != logical_schema.digest() {
            return Err(invalid(
                "bound projection belongs to another logical schema",
            ));
        }
        let physical = reader
            .schema()
            .bind_projection(
                logical
                    .keys()
                    .iter()
                    .zip(logical.providers())
                    .filter(|(_, provider)| **provider != AttributeProvider::EnhancedGraph)
                    .map(|(key, _)| key.clone()),
            )
            .map_err(|error| invalid(format!("physical projection is unavailable: {error}")))?;
        let graph_requested = logical
            .providers()
            .contains(&AttributeProvider::EnhancedGraph);
        if graph_requested && enhanced.is_none() {
            return Err(invalid(
                "logical graph projection has no enhanced graph component",
            ));
        }
        let block_compatible = !graph_requested
            && logical.keys() == physical.keys()
            && logical.kinds() == physical.kinds();
        let projection = if !graph_requested && logical.schema_digest() == physical.schema_digest()
        {
            physical
        } else {
            logical.clone()
        };
        let projection = Box::new(BlockProjection::bind(
            reader.schema(),
            Cow::Owned(projection),
            graph_requested,
        )?);
        if reader.sentence_count() != locations.sentence_count() {
            return Err(CorpusError::SentenceCountMismatch {
                component: COMPONENT,
            });
        }
        let walk = OrdinalWalk::new(reader.sentence_count());
        Ok(Self {
            reader,
            decode_pool: None,
            last_block: None,
            logical_pending: 0,
            enhanced,
            locations,
            projection,
            block_compatible,
            walk,
            terminal_failure: None,
            admission: SentenceAdmission::All,
            excluded_sentences: None,
            cancel: None,
            tokenized_admission: TokenizedAdmission::Fail,
            oversized_omissions: None,
            source_metadata: None,
            document_links: None,
            provenance: None,
            lookaround_divisions: None,
            char_offsets: true,
            candidates: None,
            sentences_proven_absent: 0,
            admitted_documents: 0,
            last_admitted_document: None,
            proven_absent_documents: Vec::new(),
        })
    }

    pub fn sentences_proven_absent(&self) -> u64 {
        self.sentences_proven_absent
    }

    /// Documents containing a returned sentence or one proven absent by the index.
    pub fn admitted_documents(&self) -> u64 {
        self.admitted_documents
    }

    pub fn oversized_omissions(&self) -> Option<OversizedSentenceOmissions> {
        self.oversized_omissions.clone()
    }

    fn count_batch_documents(&mut self, batch: &ExecutionBatch) {
        let mut documents = std::mem::take(&mut self.proven_absent_documents);
        match batch {
            ExecutionBatch::Text(sentences) => documents.extend(
                sentences
                    .iter()
                    .map(|sentence| sentence.location.document_ordinal),
            ),
            ExecutionBatch::Tokenized { sentences, .. } => documents.extend(
                sentences
                    .iter()
                    .map(|sentence| sentence.location.document_ordinal),
            ),
            ExecutionBatch::BoundTokenized { sentences, .. } => documents.extend(
                sentences
                    .iter()
                    .map(|sentence| sentence.location.document_ordinal),
            ),
        }
        self.count_admitted_documents(documents);
    }

    fn count_admitted_documents(&mut self, mut documents: Vec<u64>) {
        documents.sort_unstable();
        for document in documents {
            if self
                .last_admitted_document
                .is_none_or(|last| document > last)
            {
                self.last_admitted_document = Some(document);
                self.admitted_documents += 1;
            }
        }
    }

    /// Uses `pool` to decode multi-block batches in parallel.
    ///
    /// Without a pool, multi-block batches decode on the calling thread.
    #[must_use]
    pub fn with_decode_pool(mut self, pool: Arc<rayon::ThreadPool>) -> Self {
        self.decode_pool = Some(pool);
        self
    }

    /// Draws physical token blocks by their first corpus sentence ordinal, before decoding.
    #[must_use]
    pub fn with_block_sample(
        mut self,
        sample: Option<lingrep_core::execution::CorpusSample>,
    ) -> Self {
        self.walk = self.walk.with_sample(
            sample.filter(|sample| sample.rate_per_million() < lingrep_core::execution::RATE_SCALE),
        );
        self
    }

    #[must_use]
    pub fn without_char_offsets(mut self) -> Self {
        self.char_offsets = false;
        self
    }

    pub(crate) fn with_source_metadata(
        mut self,
        reader: Arc<crate::BlockingProvenance>,
        projection: lingrep_core::corpus::SourceMetadataProjection,
    ) -> Self {
        self.provenance = Some(reader);
        self.source_metadata = Some(projection);
        self
    }

    pub(crate) fn with_lookaround_divisions(
        mut self,
        kinds: Vec<compact_str::CompactString>,
        lookup: PreparedProvenanceLookup,
    ) -> Self {
        self.lookaround_divisions = Some((kinds.into(), lookup));
        self
    }

    #[must_use]
    pub fn with_tokenized_admission(mut self, admission: TokenizedAdmission) -> Self {
        self.tokenized_admission = admission;
        self
    }
    #[must_use]
    pub fn with_admission(mut self, admission: SentenceAdmission) -> Self {
        self.admission = admission;
        self
    }

    /// Excludes corpus sentence ordinals before decoding their tokens.
    #[must_use]
    pub fn with_excluded_sentences(mut self, exclusions: Arc<roaring::RoaringTreemap>) -> Self {
        self.excluded_sentences = Some(exclusions);
        self
    }
    /// Reads only the sentences whose corpus ordinals are in `range`.
    #[must_use]
    pub fn with_ordinal_range(mut self, range: std::ops::Range<u64>) -> Self {
        self.walk = self.walk.with_range(range, self.reader.sentence_count());
        self
    }
    /// Reads only the sentences whose corpus ordinals are in `ordinals`. A
    /// batch spans as many of them as the limits admit, so sentences that
    /// share a block decode it once.
    ///
    /// # Errors
    ///
    /// [`CorpusError::UnsortedOrdinals`] when `ordinals` do not ascend.
    pub fn with_ordinals(mut self, ordinals: Vec<u64>) -> Result<Self, CorpusError> {
        if !ordinals.is_sorted() {
            return Err(CorpusError::UnsortedOrdinals);
        }
        self.walk = self.walk.with_listed(ordinals);
        Ok(self)
    }
    #[must_use]
    pub fn with_cancellation(mut self, cancel: CancellationFlag) -> Self {
        self.cancel = Some(cancel);
        self
    }
    pub(crate) fn plan_candidates(
        &mut self,
        index: &Arc<crate::postings::PostingIndex>,
        filter: &lingrep_core::fsm::SentenceFilter,
    ) -> Result<(), CorpusError> {
        self.candidates = index.intersect_candidates(filter, |mut ordinals, limit| {
            let mut bytes = 0_u64;
            while let Some(&first) = ordinals.first() {
                let Ok((_, block)) = self.reader.block_for_sentence(first) else {
                    return false;
                };
                bytes = bytes.saturating_add(block.stored_len);
                if bytes >= limit {
                    return false;
                }
                let end = block.first_sentence + block.sentence_count;
                ordinals = &ordinals[ordinals.partition_point(|ordinal| *ordinal < end)..];
            }
            true
        });
        if self.candidates.is_none() {
            self.candidates = index.candidates(filter)?;
        }
        Ok(())
    }

    pub fn decoded_block_count(&self) -> usize {
        self.reader.decoded_block_count()
    }
    pub fn decoded_sentence_count(&self) -> usize {
        self.reader.decoded_sentence_count()
    }
    /// Returns the number of enhanced blocks decoded by this source.
    #[must_use]
    pub fn enhanced_decoded_block_count(&self) -> usize {
        self.enhanced
            .as_ref()
            .map_or(0, |reader| reader.decoded_block_count())
    }
    pub fn verified_block_count(&self) -> usize {
        self.reader.verified_block_count()
    }
    pub fn sentence_count(&self) -> u64 {
        self.reader.sentence_count()
    }

    fn fail(&mut self, ordinal: u64, error: CorpusError) -> ExecutionError {
        let message = error.to_string();
        self.terminal_failure = Some(message.clone());
        if error.is_artifact_corruption() {
            ExecutionError::Cache(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
        } else {
            ExecutionError::Source { ordinal, message }
        }
    }
}

impl PreparedSentenceSource {
    fn check_read(&self, limits: &ExecutionLimits) -> Result<(), ExecutionError> {
        if let Some(message) = &self.terminal_failure {
            return Err(ExecutionError::Source {
                ordinal: self.walk.position(),
                message: format!("previous V1 token decode failure: {message}"),
            });
        }
        limits.validate()
    }

    fn plan_batch(&mut self, limits: &ExecutionLimits) -> Result<Vec<u64>, ExecutionError> {
        let start = self.walk.position();
        let packed = self
            .pack_next(limits)
            .map_err(|(ordinal, error)| self.fail(ordinal, error))?;
        if let Some(ordinal) = packed.deferred {
            self.walk.rewind(ordinal);
        }
        if packed.ordinals.is_empty() {
            if self.walk.position() == start {
                return Err(ExecutionError::Source {
                    ordinal: start,
                    message: "V1 source made no progress".into(),
                });
            }
            return Ok(packed.ordinals);
        }
        self.drop_proven_absent(packed.ordinals, limits)
    }

    fn next_decoded_batch(
        &mut self,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        self.check_read(limits)?;
        while !self.walk.is_finished() {
            if self
                .cancel
                .as_ref()
                .is_some_and(CancellationFlag::is_cancelled)
            {
                return Ok(None);
            }
            let ordinals = self.plan_batch(limits)?;
            if ordinals.is_empty() {
                continue;
            }
            if let Some(batch) = self.decode_batch(ordinals, limits)? {
                return Ok(Some(batch));
            }
        }
        Ok(None)
    }

    pub(crate) fn with_relation_lookup(
        mut self,
        requirements: DocumentLinkRequirements,
        lookup: PreparedProvenanceLookup,
    ) -> Self {
        self.document_links = Some((requirements, lookup));
        self
    }

    /// Selects and packs the next batch of ordinals from the walk.
    fn pack_next(&mut self, limits: &ExecutionLimits) -> Result<Packed, OrdinalError> {
        let max_sentences = if self.document_links.is_some() {
            1
        } else if self.projection.graph_column.is_some() {
            limits.max_stage_sentences.min(BLOCK_SENTENCE_LIMIT)
        } else {
            limits.max_stage_sentences
        };
        let reader = &self.reader;
        let locations = &self.locations;
        let excluded = self.excluded_sentences.as_deref();
        let admission = &self.admission;
        let walk = &mut self.walk;
        let selected = std::iter::from_fn(|| {
            walk.next_sampled(|ordinal| {
                reader
                    .block_for_sentence(ordinal)
                    .map(|(_, block)| (block.first_sentence, block.sentence_count))
            })
            .transpose()
        })
        .filter_map(|selected| {
            selected
                .and_then(|ordinal| {
                    admits(ordinal, excluded, admission, |ordinal| {
                        locations.sentence(ordinal)
                    })
                    .map(|admitted| admitted.then_some(ordinal))
                    .map_err(|error| (ordinal, error))
                })
                .transpose()
        });
        pack(
            selected,
            |ordinal| reader.resident_size(ordinal),
            max_sentences,
            limits.max_tokenized_bytes,
        )
    }

    /// Drops the ordinals the postings prove absent and counts them.
    fn drop_proven_absent(
        &mut self,
        ordinals: Vec<u64>,
        limits: &ExecutionLimits,
    ) -> Result<Vec<u64>, ExecutionError> {
        let Some(candidates) = self.candidates.as_mut() else {
            return Ok(ordinals);
        };
        let reader = &self.reader;
        let mut absent = Vec::new();
        let retained = retain_candidates(
            ordinals,
            |ordinal| reader.resident_size(ordinal),
            |ordinal| candidates.contains(ordinal),
            limits.max_tokenized_bytes,
            &mut absent,
        );
        self.sentences_proven_absent += absent.len() as u64;
        let retained = retained.map_err(|(ordinal, error)| self.fail(ordinal, error))?;
        let mut runs = absent.chunk_by(|left, right| left + 1 == *right);
        while let Some(&[first, .., last] | &[first @ last]) = runs.next() {
            push_run_documents(
                &self.locations,
                first,
                last,
                &mut self.proven_absent_documents,
            )
            .map_err(|error| self.fail(first, error))?;
        }
        Ok(retained)
    }

    /// Returns `None` if the size policy skips every selected sentence.
    fn decode_batch(
        &mut self,
        ordinals: Vec<u64>,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        let mut graph_observations = if self.projection.graph_column.is_some() {
            Some(
                self.enhanced
                    .as_ref()
                    .expect("graph-bound source construction required a component")
                    .observations(&ordinals)
                    .map_err(|error| self.fail(ordinals[0], error))?,
            )
        } else {
            None
        };
        let mut decoded = self
            .reader
            .decode_bound_ordinals_reusing(
                &ordinals,
                &self.projection,
                self.char_offsets,
                self.decode_pool.as_deref(),
                Some(&mut self.last_block),
                graph_observations.as_deref(),
            )
            .map_err(|error| self.fail(ordinals[0], error))?;
        let mut locations = self
            .locations
            .sentences(&ordinals)
            .map_err(|error| self.fail(ordinals[0], error))?;
        if let Some(metadata) = &self.source_metadata {
            let reader = self
                .provenance
                .as_ref()
                .expect("metadata source has provenance");
            for page in locations.chunks_mut(crate::MAX_PROVENANCE_PAGE_SIZE) {
                let values = reader
                    .block_on(reader.view().projected_source_metadata(page, metadata))
                    .map_err(|error| ExecutionError::Source {
                        ordinal: page[0].corpus_sentence_ordinal,
                        message: error.to_string(),
                    })?;
                for (location, value) in page.iter_mut().zip(values) {
                    location.source_metadata = Some(value);
                }
            }
        }
        if let Some((kinds, lookup)) = &self.lookaround_divisions {
            for page in locations.chunks_mut(crate::MAX_PROVENANCE_PAGE_SIZE) {
                let values = match lookup {
                    PreparedProvenanceLookup::Blocking(reader) => {
                        reader.block_on(reader.view().lookaround_divisions(page, kinds))
                    }
                    PreparedProvenanceLookup::Shared { view, runtime } => {
                        runtime.block_on(view.lookaround_divisions(page, kinds))
                    }
                }
                .map_err(|error| ExecutionError::Source {
                    ordinal: page[0].corpus_sentence_ordinal,
                    message: error.to_string(),
                })?;
                for (location, value) in page.iter_mut().zip(values) {
                    location.lookaround_divisions = Some(value);
                }
            }
        }
        if let Some((requirements, lookup)) = &self.document_links {
            let sentence = ordinals[0];
            let cancelled = || {
                self.cancel
                    .as_ref()
                    .is_some_and(CancellationFlag::is_cancelled)
            };
            let admits_peer = |peer| {
                if cancelled() {
                    return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
                }
                admits(
                    peer,
                    self.excluded_sentences.as_deref(),
                    &self.admission,
                    |ordinal| self.locations.sentence(ordinal),
                )
            };
            let links = match lookup {
                PreparedProvenanceLookup::Blocking(reader) => reader.block_on(
                    reader
                        .view()
                        .scoped_document_links(sentence, *requirements, admits_peer),
                ),
                PreparedProvenanceLookup::Shared { view, runtime } => runtime
                    .block_on(view.scoped_document_links(sentence, *requirements, admits_peer)),
            };
            let links = match links {
                Err(CorpusError::Io(error))
                    if error.kind() == std::io::ErrorKind::Interrupted && cancelled() =>
                {
                    return Ok(None);
                }
                result => result.map_err(|error| ExecutionError::Source {
                    ordinal: sentence,
                    message: error.to_string(),
                })?,
            };
            if let Some(words) = decoded.pop() {
                decoded.push(words.with_document_links(links));
            }
        }
        let charges = admit_decoded(
            &mut locations,
            &mut decoded,
            graph_observations.as_mut(),
            self.tokenized_admission,
            limits.max_tokenized_bytes,
            &mut self.oversized_omissions,
        )?;
        if charges.is_empty() {
            return Ok(None);
        }
        let mut graphs = graph_observations.map(Vec::into_iter);
        let sentences = locations
            .into_iter()
            .zip(decoded)
            .map(|(location, words)| {
                let graph = graphs
                    .as_mut()
                    .map_or(EnhancedGraphInput::NotRequested, |rows| {
                        EnhancedGraphInput::Observation(
                            rows.next().expect("one graph observation per sentence"),
                        )
                    });
                ExecutionSentence {
                    location,
                    value: BoundSentenceInput::new(words, graph),
                }
            })
            .collect();
        Ok(Some(ExecutionBatch::bound_tokenized_with_charges(
            sentences, charges,
        )))
    }

    /// Reports whether the requested columns can be decoded within each block.
    /// Unrequested graph columns can differ between the logical and stored schemas.
    #[must_use]
    pub fn supports_block_local_waves(&self) -> bool {
        self.block_compatible
            && self.source_metadata.is_none()
            && self.lookaround_divisions.is_none()
            && self.document_links.is_none()
    }

    /// Targets two blocks per worker without splitting a logical batch.
    #[must_use]
    pub fn wave_batch_limit(limits: &ExecutionLimits, pool: &rayon::ThreadPool) -> usize {
        let workers = pool.current_num_threads();
        let blocks_per_batch = limits.max_stage_sentences / BLOCK_SENTENCE_LIMIT;
        if workers <= 1 || blocks_per_batch == 0 {
            1
        } else {
            (workers * 2).div_ceil(blocks_per_batch)
        }
    }

    /// Decodes up to `max_batches` logical batches in one parallel wave on
    /// `pool`, invoking `process_block` on the same worker that decoded each
    /// token block before that block's storage is dropped.
    ///
    /// Returns `Ok(None)` at clean EOF (or if cancelled before decoding), or
    /// `Ok(Some(batches))` containing each non-empty logical batch in corpus
    /// order.
    pub fn run_block_wave<T, F>(
        &mut self,
        limits: &ExecutionLimits,
        max_batches: usize,
        pool: &rayon::ThreadPool,
        process_block: F,
    ) -> Result<Option<Vec<PreparedWaveBatch<T>>>, ExecutionError>
    where
        T: Send,
        F: Fn(&PreparedBlock) -> Result<T, ExecutionError> + Sync,
    {
        self.check_read(limits)?;
        if !self.supports_block_local_waves() {
            return Err(ExecutionError::Source {
                ordinal: self.walk.position(),
                message: "prepared source requires general batch decoding".into(),
            });
        }

        let target_batches = max_batches.max(1);
        let mut wave_ordinals = Vec::with_capacity(target_batches);
        while wave_ordinals.len() < target_batches && !self.walk.is_finished() {
            if self
                .cancel
                .as_ref()
                .is_some_and(CancellationFlag::is_cancelled)
            {
                return Ok(None);
            }
            let ordinals = self.plan_batch(limits)?;
            if !ordinals.is_empty() {
                wave_ordinals.push(ordinals);
            }
        }
        if wave_ordinals.is_empty() {
            let documents = std::mem::take(&mut self.proven_absent_documents);
            self.count_admitted_documents(documents);
            return Ok(None);
        }

        struct BlockWork {
            batch_index: usize,
            block: BlockSelection,
            ordinals: Vec<u64>,
            cached: Option<Box<LoadedBlock>>,
            keep: bool,
        }

        enum BlockFailure {
            Corpus { ordinal: u64, error: CorpusError },
            Execution(ExecutionError),
        }

        enum BlockOutcome<T> {
            Cancelled,
            Done {
                batch_index: usize,
                decoded_count: usize,
                charges: Vec<usize>,
                doc_transitions: Vec<u64>,
                omissions: Option<OversizedSentenceOmissions>,
                value: Option<T>,
                loaded: Option<Box<LoadedBlock>>,
            },
        }

        let mut work = Vec::new();
        for (batch_index, ordinals) in wave_ordinals.into_iter().enumerate() {
            self.reader
                .plan_blocks(&ordinals, |block| {
                    work.push(BlockWork {
                        batch_index,
                        ordinals: ordinals[block.range()].to_vec(),
                        block,
                        cached: None,
                        keep: false,
                    });
                })
                .map_err(|(ordinal, error)| self.fail(ordinal, error))?;
        }
        if let Some(first) = work.first_mut() {
            first.cached = self.last_block.take();
        }
        if let Some(last) = work.last_mut() {
            last.keep = true;
        }

        let reader = &self.reader;
        let locations_map = &self.locations;
        let projection = &self.projection;
        let char_offsets = self.char_offsets;
        let tokenized_admission = self.tokenized_admission;
        let max_tokenized_bytes = limits.max_tokenized_bytes;
        let cancel = self.cancel.as_ref();

        let run_one = |item: BlockWork| -> Result<BlockOutcome<T>, BlockFailure> {
            if cancel.is_some_and(CancellationFlag::is_cancelled) {
                return Ok(BlockOutcome::Cancelled);
            }
            let first_ordinal = item.ordinals[0];
            let (mut sentences, loaded) = reader
                .decode_selection(
                    item.block,
                    projection,
                    char_offsets,
                    None,
                    item.cached,
                    item.keep,
                )
                .map_err(|error| BlockFailure::Corpus {
                    ordinal: first_ordinal,
                    error,
                })?;
            let decoded_count = sentences.len();

            let mut locations =
                locations_map
                    .sentences(&item.ordinals)
                    .map_err(|error| BlockFailure::Corpus {
                        ordinal: first_ordinal,
                        error,
                    })?;

            let mut omissions = None;
            let mut charges = admit_decoded(
                &mut locations,
                &mut sentences,
                None,
                tokenized_admission,
                max_tokenized_bytes,
                &mut omissions,
            )
            .map_err(BlockFailure::Execution)?;

            let mut doc_transitions = Vec::new();
            for location in &locations {
                if doc_transitions.last().copied() != Some(location.document_ordinal) {
                    doc_transitions.push(location.document_ordinal);
                }
            }

            let sentence_count = sentences.len();
            let value = if sentence_count == 0 {
                None
            } else {
                let block = PreparedBlock {
                    batch_index: item.batch_index,
                    locations,
                    sentences,
                    charges,
                };
                let result = process_block(&block).map_err(BlockFailure::Execution)?;
                charges = block.charges;
                Some(result)
            };

            Ok(BlockOutcome::Done {
                batch_index: item.batch_index,
                decoded_count,
                charges,
                doc_transitions,
                omissions,
                value,
                loaded,
            })
        };

        let outcomes: Vec<Result<BlockOutcome<T>, BlockFailure>> =
            if work.len() > 1 && pool.current_num_threads() > 1 {
                pool.install(|| work.into_par_iter().map(run_one).collect())
            } else {
                work.into_iter().map(run_one).collect()
            };

        let mut batches: Vec<PreparedWaveBatch<T>> = (0..target_batches)
            .map(|_| PreparedWaveBatch {
                charged_bytes: 0,
                peak_partition_bytes: 0,
                sentence_count: 0,
                blocks: Vec::new(),
            })
            .collect();
        let mut documents = std::mem::take(&mut self.proven_absent_documents);
        let mut total_decoded = 0usize;
        let mut max_seen_batch = 0usize;
        let projected = projection.logical.schema_digest() != reader.schema.digest();
        let mut partition_bytes = 0usize;

        for outcome in outcomes {
            match outcome {
                Err(BlockFailure::Corpus { ordinal, error }) => {
                    return Err(self.fail(ordinal, error));
                }
                Err(BlockFailure::Execution(error)) => {
                    return Err(error);
                }
                Ok(BlockOutcome::Cancelled) => {
                    return Ok(None);
                }
                Ok(BlockOutcome::Done {
                    batch_index,
                    decoded_count,
                    charges,
                    doc_transitions,
                    omissions,
                    value,
                    loaded,
                }) => {
                    total_decoded += decoded_count;
                    max_seen_batch = max_seen_batch.max(batch_index + 1);
                    if let Some(block) = omissions {
                        match &mut self.oversized_omissions {
                            Some(total) => total.count += block.count,
                            None => self.oversized_omissions = Some(block),
                        }
                    }
                    documents.extend(doc_transitions);
                    if let Some(loaded) = loaded {
                        self.last_block = Some(loaded);
                    }
                    let batch = &mut batches[batch_index];
                    if batch.sentence_count == 0 {
                        partition_bytes = 0;
                    }
                    batch.sentence_count += charges.len();
                    for charge in charges {
                        batch.charged_bytes = batch
                            .charged_bytes
                            .checked_add(charge)
                            .ok_or(ExecutionError::ResourceAccounting)?;
                        // Reprojected sources report the general runner's partitions.
                        // A storage batch flushes bytes but carries the sentence
                        // position into the next logical batch boundary.
                        if projected {
                            if self.logical_pending >= limits.max_stage_sentences {
                                self.logical_pending = 0;
                                partition_bytes = 0;
                            }
                            if charge > max_tokenized_bytes - partition_bytes {
                                partition_bytes = 0;
                            }
                            self.logical_pending += 1;
                            partition_bytes += charge;
                            batch.peak_partition_bytes =
                                batch.peak_partition_bytes.max(partition_bytes);
                        } else {
                            batch.peak_partition_bytes = batch.charged_bytes;
                        }
                    }
                    if let Some(value) = value {
                        batch.blocks.push(value);
                    }
                }
            }
        }

        self.reader
            .decoded_sentences
            .fetch_add(total_decoded, Ordering::Relaxed);
        self.count_admitted_documents(documents);
        batches.truncate(max_seen_batch);
        batches.retain(|batch| batch.sentence_count > 0);
        Ok(Some(batches))
    }
}

fn admit_decoded(
    locations: &mut Vec<crate::SentenceLocation>,
    sentences: &mut Vec<BoundTokenSentence>,
    graphs: Option<&mut Vec<EnhancedGraphObservation>>,
    policy: TokenizedAdmission,
    limit: usize,
    omissions: &mut Option<OversizedSentenceOmissions>,
) -> Result<Vec<usize>, ExecutionError> {
    debug_assert_eq!(locations.len(), sentences.len());
    if let Some(rows) = graphs.as_deref() {
        debug_assert_eq!(rows.len(), sentences.len());
    }
    let mut charges = Vec::with_capacity(sentences.len());
    for (index, words) in sentences.iter().enumerate() {
        let overflow = || ExecutionError::Source {
            ordinal: locations[0].corpus_sentence_ordinal,
            message: "V1 projected residency overflow".into(),
        };
        let mut charge = words.resident_bytes().map_err(|_| overflow())?;
        if let Some(rows) = &graphs {
            charge = rows[index]
                .resident_bytes()
                .and_then(|bytes| charge.checked_add(bytes))
                .ok_or_else(overflow)?;
        }
        charges.push(charge);
    }

    let Some(first) = charges.iter().position(|&charge| charge > limit) else {
        return Ok(charges);
    };
    let location = &locations[first];
    if policy == TokenizedAdmission::Fail {
        return Err(ExecutionError::TokenizedSentenceTooLarge {
            ordinal: location.corpus_sentence_ordinal,
            actual: charges[first],
            limit,
            source_name: Some(location.source_name.to_string()),
        });
    }
    for (location, &actual) in locations.iter().zip(&charges).skip(first) {
        if actual > limit {
            OversizedSentenceOmissions::record(
                omissions,
                location.corpus_sentence_ordinal,
                Some(Arc::clone(&location.source_name)),
                actual,
                limit,
            );
        }
    }

    fn filter<T>(rows: &mut Vec<T>, charges: &[usize], limit: usize) {
        let mut charges = charges.iter();
        rows.retain(|_| *charges.next().expect("one charge per sentence") <= limit);
    }
    filter(locations, &charges, limit);
    filter(sentences, &charges, limit);
    if let Some(rows) = graphs {
        filter(rows, &charges, limit);
    }
    charges.retain(|&charge| charge <= limit);
    Ok(charges)
}

impl SentenceBatchSource for PreparedSentenceSource {
    fn wants_lookahead(&self) -> bool {
        true
    }

    fn next_batch(
        &mut self,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        let Some(batch) = self.next_decoded_batch(limits)? else {
            let documents = std::mem::take(&mut self.proven_absent_documents);
            self.count_admitted_documents(documents);
            return Ok(None);
        };
        self.count_batch_documents(&batch);
        Ok(Some(batch))
    }
}

fn push_run_documents(
    locations: &MappedLocations,
    first: u64,
    last: u64,
    documents: &mut Vec<u64>,
) -> Result<(), CorpusError> {
    fn split(
        locations: &MappedLocations,
        (first, first_document): (u64, u64),
        (last, last_document): (u64, u64),
        documents: &mut Vec<u64>,
    ) -> Result<(), CorpusError> {
        if first_document == last_document {
            return Ok(());
        }
        if last == first + 1 {
            documents.push(last_document);
            return Ok(());
        }
        let middle = first + (last - first) / 2;
        let middle_document = locations.document_ordinal(middle)?;
        split(
            locations,
            (first, first_document),
            (middle, middle_document),
            documents,
        )?;
        split(
            locations,
            (middle, middle_document),
            (last, last_document),
            documents,
        )
    }
    let first_document = locations.document_ordinal(first)?;
    documents.push(first_document);
    split(
        locations,
        (first, first_document),
        (last, locations.document_ordinal(last)?),
        documents,
    )
}

fn bound_to_physical(
    sentence: &BoundTokenSentence,
    columns: &[(AttributeOrdinal, TokenAttributeIndex)],
) -> Result<TokenInfoSentence, CorpusError> {
    let offsets = (0..sentence.len())
        .map(|token| sentence.char_span(token))
        .collect::<Option<Vec<_>>>()
        .map(Arc::new);
    let mut tokens = Vec::with_capacity(sentence.len());
    for token_index in 0..sentence.len() {
        let source = sentence
            .token(token_index)
            .ok_or_else(|| invalid("token index"))?;
        let mut token = TokenInfo::default();
        for &(ordinal, physical) in columns {
            if let Some(value) = source.get(ordinal) {
                token.set(physical, value.into());
            }
        }
        tokens.push(token);
    }
    Ok(TokenInfoSentence::new(tokens, offsets))
}

fn encode_schema(schema: &TokenSchema) -> Result<Vec<u8>, CorpusError> {
    let mut bytes = Vec::new();
    for attribute in schema.attributes() {
        bytes.push(match attribute.kind() {
            AttributeKind::Scalar => 0,
            AttributeKind::StringSet => 1,
        });
        bytes.push(
            u8::try_from(attribute.key().as_bytes().len())
                .map_err(|_| invalid("schema key too long"))?,
        );
        bytes.extend_from_slice(attribute.key().as_bytes());
    }
    Ok(bytes)
}

fn decode_schema(bytes: &[u8]) -> Result<TokenSchema, CorpusError> {
    let mut cursor = 0;
    let mut attributes = Vec::new();
    while cursor < bytes.len() {
        let kind = match *bytes
            .get(cursor)
            .ok_or_else(|| invalid("truncated schema kind"))?
        {
            0 => AttributeKind::Scalar,
            1 => AttributeKind::StringSet,
            _ => return Err(invalid("unknown schema value kind")),
        };
        let len = usize::from(
            *bytes
                .get(cursor + 1)
                .ok_or_else(|| invalid("truncated schema key length"))?,
        );
        cursor += 2;
        let key = std::str::from_utf8(
            bytes
                .get(cursor..cursor + len)
                .ok_or_else(|| invalid("truncated schema key"))?,
        )
        .map_err(|_| invalid("schema key is not UTF-8"))?;
        attributes.push(
            SchemaAttribute::new(key, kind)
                .map_err(|_| invalid(format!("invalid schema key `{key}`")))?,
        );
        cursor += len;
    }
    TokenSchema::new(attributes).map_err(|error| invalid(format!("invalid schema: {error}")))
}

fn encode_header(
    analysis: AnalysisIdentity,
    schema: &TokenSchema,
    sentences: u64,
    tokens: u64,
    blocks: u64,
    directory: u64,
    residency: u64,
) -> Result<Vec<u8>, CorpusError> {
    let schema_len = encode_schema(schema)?.len();
    let mut bytes = Vec::with_capacity(HEADER_LEN as usize);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    bytes.extend_from_slice(&(HEADER_LEN as u32).to_le_bytes());
    bytes.extend_from_slice(&(schema.attributes().len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(schema_len as u32).to_le_bytes());
    bytes.extend_from_slice(analysis.as_bytes());
    bytes.extend_from_slice(schema.digest().as_bytes());
    bytes.extend_from_slice(&sentences.to_le_bytes());
    bytes.extend_from_slice(&tokens.to_le_bytes());
    bytes.extend_from_slice(&blocks.to_le_bytes());
    bytes.extend_from_slice(&directory.to_le_bytes());
    bytes.extend_from_slice(&residency.to_le_bytes());
    Ok(bytes)
}

fn encode_block(
    sentences: &[BoundTokenSentence],
    projection: &BoundProjection,
) -> Result<Vec<u8>, CorpusError> {
    let token_count = sentences.iter().map(BoundTokenSentence::len).sum::<usize>();
    // Not the default hasher: every token attribute value in the block is
    // looked up here, which made SipHash 16.5% of a `corpus build` profile.
    // The keys are token
    // values from the corpus being prepared by the same process, so there is
    // no untrusted-input boundary for a hash flood to cross, and the string
    // table's order is insertion order rather than iteration order — the
    // encoded block is byte-identical either way.
    let mut ids = FxHashMap::<String, u32>::default();
    let mut strings = Vec::<String>::new();
    // One traversal, not two. Interning assigns the id and the cell is written
    // with it immediately, so each value is hashed once and each token row is
    // walked once. The cells trail the string table in the encoded block, so
    // they are built here and appended after it below; the bytes are the same
    // either order.
    let mut cells = Vec::<u8>::with_capacity(token_count * projection.len() * 4);
    for sentence in sentences {
        for token_index in 0..sentence.len() {
            let token = sentence
                .token(token_index)
                .ok_or_else(|| invalid("token index"))?;
            for ordinal in 0..projection.len() {
                let ordinal = AttributeOrdinal::new(ordinal as u8);
                let kind = projection
                    .kind(ordinal)
                    .ok_or_else(|| invalid("projection kind"))?;
                match (kind, token.value(ordinal)) {
                    (AttributeKind::Scalar, Some(AttributeValueRef::Scalar(value))) => {
                        let id = intern(value, &mut ids, &mut strings)?;
                        cells.extend_from_slice(&id.to_le_bytes());
                    }
                    (AttributeKind::Scalar, None) => {
                        cells.extend_from_slice(&0_u32.to_le_bytes());
                    }
                    (AttributeKind::StringSet, Some(AttributeValueRef::StringSet(values))) => {
                        cells.extend_from_slice(&(values.len() as u32).to_le_bytes());
                        for value in values {
                            let id = intern(value, &mut ids, &mut strings)?;
                            cells.extend_from_slice(&id.to_le_bytes());
                        }
                    }
                    (AttributeKind::StringSet, None) => {
                        cells.extend_from_slice(&0_u32.to_le_bytes());
                    }
                    (AttributeKind::Scalar, Some(AttributeValueRef::StringSet(_))) => {
                        return Err(invalid("scalar/set mismatch"));
                    }
                    (AttributeKind::StringSet, Some(AttributeValueRef::Scalar(_))) => {
                        return Err(invalid("set/scalar mismatch"));
                    }
                }
            }
        }
    }
    let mut string_bytes = Vec::new();
    string_bytes.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    for value in &strings {
        string_bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
        string_bytes.extend_from_slice(value.as_bytes());
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(if sentences.iter().any(|s| !s.spans().is_empty()) {
        SPAN_BLOCK_MAGIC
    } else {
        BLOCK_MAGIC
    });
    bytes.extend_from_slice(&(projection.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(sentences.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(token_count as u64).to_le_bytes());
    bytes.extend_from_slice(&(string_bytes.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&string_bytes);
    let mut start = 0_u64;
    for sentence in sentences {
        bytes.extend_from_slice(&start.to_le_bytes());
        bytes.extend_from_slice(&(sentence.len() as u64).to_le_bytes());
        start += sentence.len() as u64;
    }
    for sentence in sentences {
        let present = sentence.char_span(0).is_some();
        let has_spans = !sentence.spans().is_empty();
        let has_annotations = sentence
            .spans()
            .iter()
            .any(|span| span.annotations.is_some());
        let flags =
            u32::from(present) | (u32::from(has_spans) << 1) | (u32::from(has_annotations) << 2);
        bytes.extend_from_slice(&flags.to_le_bytes());
        if present {
            let mut previous = None;
            for token in 0..sentence.len() {
                let span = sentence
                    .char_span(token)
                    .ok_or_else(|| invalid("incomplete offsets"))?;
                validate_char_span(previous, span)?;
                bytes.extend_from_slice(&span.start.to_le_bytes());
                bytes.extend_from_slice(&span.end.to_le_bytes());
                previous = Some(span);
            }
        }
        if has_spans {
            bytes.extend_from_slice(&(sentence.spans().len() as u32).to_le_bytes());
            for span in sentence.spans() {
                for field in [
                    span.start as u32,
                    span.end as u32,
                    span.head.map_or(u32::MAX, |i| i as u32),
                    span.governor.map_or(u32::MAX, |i| i as u32),
                    span.kind.len() as u32,
                    span.label.as_ref().map_or(u32::MAX, |s| s.len() as u32),
                ] {
                    bytes.extend_from_slice(&field.to_le_bytes());
                }
                bytes.extend_from_slice(span.kind.as_bytes());
                if let Some(label) = &span.label {
                    bytes.extend_from_slice(label.as_bytes());
                }
                if has_annotations {
                    if let Some(annotations) = &span.annotations {
                        let payload = serde_json::to_vec(annotations)
                            .map_err(|error| invalid(error.to_string()))?;
                        let length = u32::try_from(payload.len())
                            .map_err(|_| invalid("span annotation size overflow"))?;
                        bytes.extend_from_slice(&length.to_le_bytes());
                        bytes.extend_from_slice(&payload);
                    } else {
                        bytes.extend_from_slice(&0u32.to_le_bytes());
                    }
                }
            }
        }
    }
    bytes.extend_from_slice(&cells);
    Ok(bytes)
}

fn decode_block(
    raw: &[u8],
    entry: DirectoryEntry,
    plan: &BlockProjection<'_>,
    locals: &[usize],
    char_offsets: bool,
    max_selected_bytes: Option<usize>,
) -> Result<Vec<BoundTokenSentence>, CorpusError> {
    decode_rows(
        &DecodedTables::read(raw, entry, plan.stored.len())?,
        plan,
        locals,
        char_offsets,
        BlockRead::Once(max_selected_bytes),
        None,
    )
}

#[derive(yoke::Yokeable)]
struct DecodedTables<'a> {
    raw: &'a [u8],
    strings: Vec<&'a str>,
    ranges: Vec<Range<usize>>,
    supports_spans: bool,
    annotation_bounds: Range<usize>,
}

impl<'a> DecodedTables<'a> {
    fn read(raw: &'a [u8], entry: DirectoryEntry, width: usize) -> Result<Self, CorpusError> {
        let tables = block_tables(raw, entry, width)?;
        Ok(Self {
            raw,
            strings: decode_strings(tables.strings)?,
            ranges: sentence_token_ranges(&tables, entry)?,
            supports_spans: tables.supports_spans,
            annotation_bounds: tables.annotation_bounds,
        })
    }
}

#[derive(Clone, Copy, Default)]
struct SentenceOffsets {
    annotations: usize,
    cells: usize,
}

enum BlockRead<'a> {
    Once(Option<usize>),
    Build(&'a mut [SentenceOffsets]),
    Reuse(&'a [SentenceOffsets]),
}

struct BlockTables<'a> {
    supports_spans: bool,
    strings: &'a [u8],
    sentences: &'a [u8],
    annotation_bounds: Range<usize>,
}

fn block_tables<'a>(
    raw: &'a [u8],
    entry: DirectoryEntry,
    expected_width: usize,
) -> Result<BlockTables<'a>, CorpusError> {
    let supports_spans = match slice(raw, 0, 8)? {
        magic if magic == BLOCK_MAGIC => false,
        magic if magic == SPAN_BLOCK_MAGIC => true,
        _ => return Err(invalid("wrong V1 block magic")),
    };
    let width = read_u32(raw, 8)? as usize;
    let sentences = u64::from(read_u32(raw, 12)?);
    let tokens = read_u64(raw, 16)?;
    let strings_len = read_u64(raw, 24)?;
    if width != expected_width
        || sentences != entry.sentence_count
        || tokens != entry.token_count
        || usize::try_from(tokens).is_err()
    {
        return Err(invalid("V1 block shape differs from its directory/schema"));
    }
    let strings = slice(raw, BLOCK_HEADER_LEN, strings_len)?;
    let sentence_offset = BLOCK_HEADER_LEN + strings_len;
    let sentence_len = sentences * SENTENCE_ENTRY_LEN;
    let sentences = slice(raw, sentence_offset, sentence_len)?;
    // Each sentence has a flags word. Even a missing scalar or an empty
    // set needs one word per cell after the variable-length annotations.
    let start = (sentence_offset + sentence_len) as usize;
    let end = (tokens as usize)
        .checked_mul(width * 4)
        .and_then(|bytes| raw.len().checked_sub(bytes))
        .filter(|&end| end >= start + entry.sentence_count as usize * 4)
        .ok_or_else(|| invalid("truncated cell"))?;
    Ok(BlockTables {
        supports_spans,
        strings,
        sentences,
        annotation_bounds: start..end,
    })
}

fn sentence_token_ranges(
    tables: &BlockTables<'_>,
    entry: DirectoryEntry,
) -> Result<Vec<Range<usize>>, CorpusError> {
    let mut ranges = Vec::with_capacity(entry.sentence_count as usize);
    let mut next = 0_u64;
    for index in 0..entry.sentence_count {
        let offset = index * SENTENCE_ENTRY_LEN;
        let start = read_u64(tables.sentences, offset)?;
        let count = read_u64(tables.sentences, offset + 8)?;
        let end = start
            .checked_add(count)
            .filter(|end| start == next && *end <= entry.token_count)
            .ok_or_else(|| invalid("non-canonical sentence table"))?;
        ranges.push(start as usize..end as usize);
        next = end;
    }
    if next != entry.token_count {
        return Err(invalid("invalid sentence selection"));
    }
    Ok(ranges)
}

enum DecodedCells<'a> {
    Scalars(Vec<Option<CompactString>>),
    Mixed(lingrep_core::token_match::MixedTokenBuilder<'a>),
}

const INLINE_SCALAR_CACHE_ENTRIES: usize = 256;

struct InlineScalarCache([Option<(u32, CompactString)>; INLINE_SCALAR_CACHE_ENTRIES]);

fn materialize_string(value: &str) -> CompactString {
    #[cfg(feature = "bench-instrumentation")]
    {
        pipeline_work::add(Counter::PreparedStringsMaterialized, 1);
        pipeline_work::add(Counter::PreparedStringBytes, value.len());
    }
    CompactString::new(value)
}

impl InlineScalarCache {
    fn new() -> Self {
        Self([const { None }; INLINE_SCALAR_CACHE_ENTRIES])
    }

    fn materialize(&mut self, id: u32, strings: &[&str]) -> CompactString {
        let entry = &mut self.0[id as usize % INLINE_SCALAR_CACHE_ENTRIES];
        if let Some((cached_id, value)) = entry
            && *cached_id == id
        {
            return value.clone();
        }
        let value = materialize_string(strings[id as usize - 1]);
        if !value.is_heap_allocated() {
            *entry = Some((id, value.clone()));
        }
        value
    }
}

impl<'a> DecodedCells<'a> {
    fn new(
        projection: &'a BoundProjection,
        tokens: usize,
        cells: usize,
    ) -> Result<Self, CorpusError> {
        if !projection.contains_sets() {
            return Ok(Self::Scalars(vec![None; cells]));
        }
        lingrep_core::token_match::MixedTokenBuilder::new(projection, tokens)
            .map(Self::Mixed)
            .map_err(|_| invalid("projected cell count overflow"))
    }

    fn store_scalar(
        &mut self,
        index: usize,
        value: Option<CompactString>,
    ) -> Result<(), CorpusError> {
        match self {
            Self::Scalars(values) => values[index] = value,
            Self::Mixed(values) => {
                if !values.store_scalar(index, value) {
                    return Err(invalid("selected scalar is absent from the projection"));
                }
            }
        }
        Ok(())
    }

    fn store_set(&mut self, index: usize, set: Vec<CompactString>) -> Result<(), CorpusError> {
        if let Self::Mixed(values) = self
            && values.store_set(index, set)
        {
            return Ok(());
        }
        Err(invalid("selected set is absent from the projection"))
    }

    fn finish(
        self,
        projection: &BoundProjection,
        tokens: usize,
    ) -> Result<BoundTokenSentence, CorpusError> {
        match self {
            Self::Scalars(values) => {
                BoundTokenSentence::from_projected_values(projection, tokens, values)
            }
            Self::Mixed(values) => values.finish(),
        }
        .map_err(|_| invalid("decoded values disagree with projection"))
    }
}

struct SharedScalarBuilder {
    remap: Vec<u32>,
    strings: Vec<CompactString>,
    has_heap_strings: bool,
}

impl SharedScalarBuilder {
    fn new(string_count: usize) -> Self {
        Self {
            remap: vec![0; string_count + 1],
            strings: Vec::new(),
            has_heap_strings: false,
        }
    }

    #[inline(always)]
    fn map_id(&mut self, raw_id: u32, strings: &[&str]) -> u32 {
        if raw_id == 0 {
            return 0;
        }
        let slot = &mut self.remap[raw_id as usize];
        if *slot == 0 {
            let value = materialize_string(strings[raw_id as usize - 1]);
            if value.is_heap_allocated() {
                self.has_heap_strings = true;
            }
            self.strings.push(value);
            *slot = self.strings.len() as u32;
        }
        *slot
    }

    fn finish_sentences(
        self,
        cells: Vec<u32>,
        ranges: &[Range<usize>],
        locals: &[usize],
        projection: &BoundProjection,
        offsets: Vec<Option<Arc<Vec<CharSpan>>>>,
        annotations: Vec<Vec<SentenceSpan>>,
    ) -> Result<Vec<BoundTokenSentence>, CorpusError> {
        let proj_len = projection.len();
        let has_heap = self.has_heap_strings;
        let block = Arc::new(SharedScalarBlock::from_validated_parts(
            projection.keys().into(),
            self.strings.into_boxed_slice(),
            cells.into_boxed_slice(),
        ));
        let mut sentences = Vec::with_capacity(locals.len());
        let mut offset = 0usize;
        for ((&local, char_offsets), spans) in locals.iter().zip(offsets).zip(annotations) {
            let token_count = ranges[local].len();
            let len = token_count * proj_len;
            let base_bytes = len
                .checked_mul(std::mem::size_of::<Option<CompactString>>())
                .ok_or_else(|| invalid("projected residency overflow"))?;
            let value_bytes = if has_heap {
                let heap_bytes = block
                    .slice_heap_bytes(offset, len)
                    .map_err(|_| invalid("projected residency overflow"))?;
                base_bytes
                    .checked_add(heap_bytes)
                    .ok_or_else(|| invalid("projected residency overflow"))?
            } else {
                base_bytes
            };
            let sentence = BoundTokenSentence::from_shared_scalar_slice(
                projection,
                token_count,
                Arc::clone(&block),
                offset as u32,
                len as u32,
                value_bytes,
            )
            .map_err(|_| invalid("decoded values disagree with projection"))?
            .with_char_offsets(char_offsets)
            .with_spans(spans)
            .map_err(invalid)?;
            sentences.push(sentence);
            offset += len;
        }
        Ok(sentences)
    }
}

struct StoredColumn {
    kind: AttributeKind,
    output: Option<usize>,
    derived: Vec<(usize, Annotation)>,
}

impl StoredColumn {
    fn requested(&self) -> bool {
        self.output.is_some() || !self.derived.is_empty()
    }
}

enum CellLayout {
    ScalarRows(Vec<usize>),
    MixedRowsWithScalarOutput,
    PerSentence,
}

struct BlockProjection<'a> {
    logical: Cow<'a, BoundProjection>,
    stored: Vec<StoredColumn>,
    layout: CellLayout,
    compatible: bool,
    graph_column: Option<usize>,
}

impl<'a> BlockProjection<'a> {
    fn bind(
        schema: &TokenSchema,
        logical: Cow<'a, BoundProjection>,
        reconstruct_graph: bool,
    ) -> Result<Self, CorpusError> {
        let mut stored = schema
            .attributes()
            .iter()
            .map(|attr| StoredColumn {
                kind: attr.kind(),
                output: None,
                derived: Vec::new(),
            })
            .collect::<Vec<_>>();
        let mut graph_column = None;
        let mut compatible = true;
        let mut scalar_columns = stored
            .iter()
            .all(|c| c.kind == AttributeKind::Scalar)
            .then(|| Vec::with_capacity(logical.len()));
        for (output, key) in logical.keys().iter().enumerate() {
            if reconstruct_graph && logical.providers()[output] == AttributeProvider::EnhancedGraph
            {
                graph_column.get_or_insert(output);
                compatible &= logical.kinds()[output] == AttributeKind::StringSet;
                continue;
            }
            if schema.digest() != logical.schema_digest() {
                compatible &= schema.kind_for_key(key) == Some(logical.kinds()[output]);
            }
            let field = logical.annotation(output);
            let source = field.map_or(key.as_str(), |f| f.source());
            let input = schema
                .keys()
                .iter()
                .position(|candidate| candidate.as_str() == source)
                .ok_or_else(|| invalid("projection key absent"))?;
            if let Some(field) = field {
                stored[input].derived.push((output, field.clone()));
            } else {
                stored[input].output = Some(output);
                if let Some(columns) = &mut scalar_columns {
                    columns.push(input);
                }
            }
        }
        let layout = if logical.contains_sets() || stored.iter().any(|c| !c.derived.is_empty()) {
            CellLayout::PerSentence
        } else if let Some(columns) = scalar_columns {
            CellLayout::ScalarRows(columns)
        } else {
            CellLayout::MixedRowsWithScalarOutput
        };
        Ok(Self {
            logical,
            stored,
            layout,
            compatible,
            graph_column,
        })
    }
}

/// Only a successful full scan can supply offsets for later reads of the same bytes.
fn decode_rows(
    tables: &DecodedTables<'_>,
    plan: &BlockProjection<'_>,
    locals: &[usize],
    char_offsets: bool,
    mut read: BlockRead<'_>,
    graphs: Option<&[EnhancedGraphObservation]>,
) -> Result<Vec<BoundTokenSentence>, CorpusError> {
    let max_selected_bytes = match read {
        BlockRead::Once(limit) => limit,
        BlockRead::Build(_) | BlockRead::Reuse(_) => None,
    };
    let indexed = matches!(read, BlockRead::Reuse(_));
    let raw = &tables.raw[..tables.annotation_bounds.end];
    let supports_spans = tables.supports_spans;
    let strings = tables.strings.as_slice();
    let ranges = tables.ranges.as_slice();
    let sentence_count = ranges.len();
    if locals.iter().any(|local| *local >= sentence_count) {
        return Err(invalid("invalid sentence selection"));
    }
    if locals.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid("sentence selection must be strictly increasing"));
    }
    let projection = plan.logical.as_ref();
    let attributes = &plan.stored;
    #[cfg(feature = "bench-instrumentation")]
    pipeline_work::add(
        Counter::PreparedProjectedColumns,
        attributes
            .iter()
            .filter(|column| column.requested())
            .count(),
    );
    let proj_len = projection.len();
    let mut total_selected_cells = 0;
    let mut selected_bytes = 0usize;
    for &local in locals {
        let cells = ranges[local]
            .len()
            .checked_mul(proj_len)
            .ok_or_else(|| invalid("projected cell residency overflow"))?;
        let bytes = cells
            .checked_mul(std::mem::size_of::<ProjectedAttributeValue>())
            .ok_or_else(|| invalid("projected cell residency overflow"))?;
        selected_bytes = selected_bytes
            .checked_add(bytes)
            .ok_or_else(|| invalid("projected residency overflow"))?;
        total_selected_cells += cells;
    }
    if max_selected_bytes.is_some_and(|limit| selected_bytes > limit) {
        return Ok(Vec::new());
    }
    let mut cursor = tables.annotation_bounds.start;
    let mut offsets = Vec::with_capacity(locals.len());
    let mut annotations = Vec::with_capacity(locals.len());
    // A fresh scan validates every sentence. An indexed read visits only selected rows.
    let visit_count = if indexed {
        locals.len()
    } else {
        sentence_count
    };
    let visits = || {
        let mut selected = locals.iter().copied().enumerate().peekable();
        (0..visit_count).map(move |i| {
            if indexed {
                return (locals[i], Some(i));
            }
            let output = selected
                .next_if(|&(_, local)| local == i)
                .map(|(slot, _)| slot);
            (i, output)
        })
    };
    for (local, output) in visits() {
        let range = &ranges[local];
        match &mut read {
            BlockRead::Once(_) => {}
            BlockRead::Build(index) => index[local].annotations = cursor,
            BlockRead::Reuse(index) => cursor = index[local].annotations,
        }
        let flags = read_u32_at(raw, &mut cursor)?;
        if flags > 7 || (flags & 4 != 0 && flags & 2 == 0) || (!supports_spans && flags > 1) {
            return Err(invalid("invalid sentence annotation flags"));
        }
        let present = flags & 1 != 0;
        let selected = output.is_some();
        let span_bytes = if present {
            let len = range
                .len()
                .checked_mul(8)
                .ok_or_else(|| invalid("character offset length overflow"))?;
            let bytes = slice(raw, cursor as u64, len as u64)?;
            cursor += bytes.len();
            bytes
        } else {
            &[]
        };
        // Graph projections have always grown offsets by appending each span.
        // Capacity affects both batch admission and the published tokenized_bytes.
        let mut spans = if selected && present && char_offsets && graphs.is_none() {
            Vec::with_capacity(range.len())
        } else {
            Vec::new()
        };
        if present {
            let mut previous = None;
            for &[a, b, c, d, e, f, g, h] in span_bytes.as_chunks::<8>().0 {
                let span = CharSpan::new(
                    u32::from_le_bytes([a, b, c, d]),
                    u32::from_le_bytes([e, f, g, h]),
                );
                validate_char_span(previous, span)?;
                if selected && char_offsets {
                    spans.push(span);
                }
                previous = Some(span);
            }
        }
        let mut annotation = Vec::new();
        if flags & 2 != 0 {
            let count = read_u32_at(raw, &mut cursor)? as usize;
            if count == 0 || count > (raw.len() - cursor) / 24 {
                return Err(invalid("invalid span table length"));
            }
            if selected {
                selected_bytes = selected_bytes
                    .saturating_add(count.saturating_mul(std::mem::size_of::<SentenceSpan>()));
                if max_selected_bytes.is_some_and(|limit| selected_bytes > limit) {
                    return Ok(Vec::new());
                }
                annotation.reserve_exact(count);
            }
            for _ in 0..count {
                let start = read_u32_at(raw, &mut cursor)? as usize;
                let end = read_u32_at(raw, &mut cursor)? as usize;
                let head = read_u32_at(raw, &mut cursor)?;
                let governor = read_u32_at(raw, &mut cursor)?;
                let kind_len = read_u32_at(raw, &mut cursor)?;
                let label_len = read_u32_at(raw, &mut cursor)?;
                let mut string = |len: u32| -> Result<&str, CorpusError> {
                    let bytes = slice(raw, cursor as u64, u64::from(len))?;
                    cursor += bytes.len();
                    std::str::from_utf8(bytes).map_err(|_| invalid("invalid span string"))
                };
                let kind = string(kind_len)?;
                let label = (label_len != u32::MAX)
                    .then(|| string(label_len))
                    .transpose()?;
                let extra = if flags & 4 != 0 {
                    let len = read_u32_at(raw, &mut cursor)?;
                    let payload = slice(raw, cursor as u64, u64::from(len))?;
                    cursor += payload.len();
                    payload
                } else {
                    &[]
                };
                if selected {
                    selected_bytes =
                        selected_bytes.saturating_add(kind.len() + label.map_or(0, str::len));
                    if max_selected_bytes.is_some_and(|limit| selected_bytes > limit) {
                        return Ok(Vec::new());
                    }
                    let annotations = if extra.is_empty() {
                        None
                    } else {
                        let annotations: Box<lingrep_core::token_match::SpanAnnotations> =
                            serde_json::from_slice(extra)
                                .map_err(|error| invalid(error.to_string()))?;
                        selected_bytes =
                            selected_bytes.saturating_add(annotations.resident_bytes());
                        if max_selected_bytes.is_some_and(|limit| selected_bytes > limit) {
                            return Ok(Vec::new());
                        }
                        Some(annotations)
                    };
                    annotation.push(SentenceSpan {
                        annotations,
                        kind: kind.to_owned(),
                        start,
                        end,
                        head: (head != u32::MAX).then_some(head as usize),
                        label: label.map(str::to_owned),
                        governor: (governor != u32::MAX).then_some(governor as usize),
                    });
                }
            }
        }
        if selected {
            annotations.push(annotation);
            offsets.push((present && char_offsets).then(|| Arc::new(spans)));
        }
    }
    let raw = tables.raw;
    let row_bytes = attributes.len() * 4;
    let shared_scalar_eligible =
        max_selected_bytes.is_none() && u32::try_from(total_selected_cells).is_ok();

    if let CellLayout::ScalarRows(columns) = &plan.layout
        && row_bytes > 0
        && shared_scalar_eligible
    {
        if !indexed {
            if cursor != tables.annotation_bounds.end {
                return Err(invalid("trailing V1 block bytes"));
            }
            let ids = raw[cursor..].as_chunks::<4>().0;
            let max_id = ids
                .iter()
                .copied()
                .map(u32::from_le_bytes)
                .max()
                .unwrap_or_default();
            if max_id as usize > strings.len() {
                return Err(invalid("invalid scalar string id"));
            }
        }
        let start_of_cells = tables.annotation_bounds.end;
        if let BlockRead::Build(offsets) = read {
            for (offset, range) in offsets.iter_mut().zip(ranges) {
                offset.cells = start_of_cells + range.start * row_bytes;
            }
        }
        let mut builder = SharedScalarBuilder::new(strings.len());
        let mut cells = Vec::with_capacity(total_selected_cells);
        for &local in locals {
            let start = start_of_cells + ranges[local].start * row_bytes;
            let end = start + ranges[local].len() * row_bytes;
            for bytes in raw[start..end].chunks_exact(row_bytes) {
                let row = bytes.as_chunks::<4>().0;
                for &stored in columns {
                    cells.push(builder.map_id(u32::from_le_bytes(row[stored]), strings));
                }
            }
        }
        return builder.finish_sentences(cells, ranges, locals, projection, offsets, annotations);
    }

    let mut shared_mixed = (shared_scalar_eligible
        && matches!(plan.layout, CellLayout::MixedRowsWithScalarOutput))
    .then(|| {
        (
            SharedScalarBuilder::new(strings.len()),
            vec![0u32; total_selected_cells],
        )
    });

    let mut set = Vec::new();
    let mut selected_base = 0;
    let mut inline_cache = InlineScalarCache::new();
    let mut selected = if shared_mixed.is_some() {
        Vec::new()
    } else {
        locals
            .iter()
            .map(|local| {
                let len = ranges[*local].len();
                Ok((len, DecodedCells::new(projection, len, len * proj_len)?))
            })
            .collect::<Result<Vec<_>, CorpusError>>()?
    };
    for (local, owner) in visits() {
        match &mut read {
            BlockRead::Once(_) => {}
            BlockRead::Build(index) => index[local].cells = cursor,
            BlockRead::Reuse(index) => cursor = index[local].cells,
        }
        if attributes.is_empty() {
            continue;
        }
        let (words, tail) = raw[cursor..].as_chunks::<4>();
        let mut words = words;
        for token in 0..ranges[local].len() {
            let mut column = 0;
            while column < attributes.len() {
                let Some((&word, rest)) = words.split_first() else {
                    return Err(invalid("truncated cell"));
                };
                words = rest;
                let stored = column;
                column += 1;
                let header = u32::from_le_bytes(word);
                // A zero header has no payload for either kind. Stop at the row
                // boundary so that the next token still gets its own index.
                if header == 0 {
                    while attributes.len() - column >= 8 && words.starts_with(&[[0; 4]; 8]) {
                        column += 8;
                        words = &words[8..];
                    }
                    continue;
                }
                let attribute = &attributes[stored];
                match attribute.kind {
                    AttributeKind::Scalar => {
                        let id = header;
                        if id as usize > strings.len() {
                            return Err(invalid("invalid scalar string id"));
                        }
                        if let Some(projected) = attribute.output
                            && let Some(local_index) = owner
                        {
                            let cell = token * proj_len + projected;
                            if let Some((builder, cells)) = &mut shared_mixed {
                                cells[selected_base + cell] = builder.map_id(id, strings);
                            } else {
                                selected_bytes =
                                    selected_bytes.saturating_add(strings[id as usize - 1].len());
                                if max_selected_bytes.is_some_and(|limit| selected_bytes > limit) {
                                    return Ok(Vec::new());
                                }
                                selected[local_index].1.store_scalar(
                                    cell,
                                    Some(inline_cache.materialize(id, strings)),
                                )?;
                            }
                        }
                    }
                    AttributeKind::StringSet => {
                        let count = header as usize;
                        let selected_cell = owner.filter(|_| attribute.requested());
                        if selected_cell.is_some() {
                            selected_bytes = selected_bytes.saturating_add(
                                count.saturating_mul(std::mem::size_of::<CompactString>()),
                            );
                            if max_selected_bytes.is_some_and(|limit| selected_bytes > limit) {
                                return Ok(Vec::new());
                            }
                        }
                        set.clear();
                        for _ in 0..count {
                            let Some((&word, rest)) = words.split_first() else {
                                return Err(invalid("truncated cell"));
                            };
                            words = rest;
                            let id = u32::from_le_bytes(word) as usize;
                            if id == 0 || id > strings.len() {
                                return Err(invalid("invalid set string id"));
                            }
                            if selected_cell.is_some() {
                                selected_bytes =
                                    selected_bytes.saturating_add(strings[id - 1].len());
                                if max_selected_bytes.is_some_and(|limit| selected_bytes > limit) {
                                    return Ok(Vec::new());
                                }
                                set.push(strings[id - 1]);
                            }
                        }
                        if let Some(local_index) = selected_cell {
                            let base = token * proj_len;
                            let cells = &mut selected[local_index].1;
                            let row =
                                lingrep_core::corpus::conllu::annotations::AnnotationRow::borrowed(
                                    &set,
                                );
                            for (ordinal, field) in &attribute.derived {
                                let value = row.decode(field);
                                let bytes = match &value {
                                    ProjectedAttributeValue::Scalar(s) => {
                                        s.as_ref().map_or(0, CompactString::len)
                                    }
                                    ProjectedAttributeValue::StringSet(items) => items
                                        .iter()
                                        .map(|v| v.len() + std::mem::size_of::<CompactString>())
                                        .sum(),
                                };
                                selected_bytes = selected_bytes.saturating_add(bytes);
                                if max_selected_bytes.is_some_and(|limit| selected_bytes > limit) {
                                    return Ok(Vec::new());
                                }
                                match value {
                                    ProjectedAttributeValue::Scalar(s) => {
                                        cells.store_scalar(base + ordinal, s)?
                                    }
                                    ProjectedAttributeValue::StringSet(items) => {
                                        cells.store_set(base + ordinal, items)?
                                    }
                                }
                            }
                            if let Some(projected) = attribute.output {
                                cells.store_set(
                                    base + projected,
                                    set.iter().copied().map(materialize_string).collect(),
                                )?;
                            }
                        }
                    }
                }
            }
        }
        cursor = raw.len() - tail.len() - words.len() * 4;
        if owner.is_some() {
            selected_base += ranges[local].len() * proj_len;
        }
    }
    if !indexed && cursor != raw.len() {
        return Err(invalid("trailing V1 block bytes"));
    }
    if let Some((builder, cells)) = shared_mixed {
        return builder.finish_sentences(cells, ranges, locals, projection, offsets, annotations);
    }
    if let Some(graphs) = graphs {
        let column = plan
            .graph_column
            .ok_or_else(|| invalid("missing enhanced graph column"))?;
        for ((len, cells), graph) in selected.iter_mut().zip(graphs) {
            let adjacency = graph.word_adjacency_values(*len).map_err(|message| {
                invalid(format!(
                    "enhanced projection reconstruction failed: {message}"
                ))
            })?;
            for (token, values) in adjacency.into_iter().enumerate() {
                cells.store_set(token * proj_len + column, values)?;
            }
        }
    }
    selected
        .into_iter()
        .zip(offsets)
        .zip(annotations)
        .map(|(((len, values), offsets), annotations)| {
            values
                .finish(projection, len)?
                .with_char_offsets(offsets)
                .with_spans(annotations)
                .map_err(invalid)
        })
        .collect()
}

fn validate_char_span(previous: Option<CharSpan>, span: CharSpan) -> Result<(), CorpusError> {
    if span.start >= span.end
        || previous.is_some_and(|previous| previous != span && previous.end > span.start)
    {
        return Err(invalid("invalid or unordered character offsets"));
    }
    Ok(())
}

/// Returns the id this value already carries, assigning the next one when the
/// block has not seen it before. Ids start at 1; 0 is the absent-value marker.
fn intern(
    value: &str,
    ids: &mut FxHashMap<String, u32>,
    strings: &mut Vec<String>,
) -> Result<u32, CorpusError> {
    if let Some(&id) = ids.get(value) {
        return Ok(id);
    }
    let id = u32::try_from(strings.len() + 1).map_err(|_| invalid("too many interned strings"))?;
    ids.insert(value.to_owned(), id);
    strings.push(value.to_owned());
    Ok(id)
}

fn decode_strings(bytes: &[u8]) -> Result<Vec<&str>, CorpusError> {
    let count = read_u32(bytes, 0)? as usize;
    let mut cursor = 4;
    let mut strings = Vec::with_capacity(count.min(bytes.len() / 4));
    for _ in 0..count {
        let len = read_u32_at(bytes, &mut cursor)? as usize;
        let value = std::str::from_utf8(
            bytes
                .get(cursor..cursor + len)
                .ok_or_else(|| invalid("truncated string"))?,
        )
        .map_err(|_| invalid("string is not UTF-8"))?;
        strings.push(value);
        cursor += len;
    }
    if cursor != bytes.len() {
        return Err(invalid("trailing string table bytes"));
    }
    Ok(strings)
}

fn encoded_sentence_upper_bound(
    sentence: &BoundTokenSentence,
    projection: &BoundProjection,
) -> Result<u64, CorpusError> {
    let mut bytes = SENTENCE_ENTRY_LEN + 4;
    if !sentence.spans().is_empty() {
        bytes += 4;
        let has_annotations = sentence
            .spans()
            .iter()
            .any(|span| span.annotations.is_some());
        for span in sentence.spans() {
            bytes = bytes
                .checked_add(
                    24 + span.kind.len() as u64 + span.label.as_ref().map_or(0, |s| s.len() as u64),
                )
                .ok_or_else(|| invalid("span table size overflow"))?;
            if has_annotations {
                let payload = span
                    .annotations
                    .as_ref()
                    .map(serde_json::to_vec)
                    .transpose()
                    .map_err(|error| invalid(error.to_string()))?;
                bytes = bytes
                    .checked_add(4 + payload.map_or(0, |value| value.len() as u64))
                    .ok_or_else(|| invalid("span annotation size overflow"))?;
            }
        }
    }
    if sentence.char_span(0).is_some() {
        bytes = bytes
            .checked_add(
                (sentence.len() as u64)
                    .checked_mul(8)
                    .ok_or_else(|| invalid("offset size overflow"))?,
            )
            .ok_or_else(|| invalid("offset size overflow"))?;
    }
    // Every cell takes four bytes, and every value in it a four-byte length
    // and its text.
    let (values, value_bytes) = sentence.value_extent();
    (sentence.len() as u64)
        .checked_mul(projection.len() as u64)
        .and_then(|cells| cells.checked_add(values as u64))
        .and_then(|words| words.checked_mul(4))
        .and_then(|fixed| fixed.checked_add(value_bytes as u64))
        .and_then(|cells| bytes.checked_add(cells))
        .ok_or_else(|| invalid("sentence size overflow"))
}

fn encode_directory_entry(entry: DirectoryEntry) -> [u8; 80] {
    let mut bytes = [0; 80];
    for (index, value) in [
        entry.first_sentence,
        entry.sentence_count,
        entry.file_offset,
        entry.stored_len,
        entry.raw_len,
        entry.token_count,
    ]
    .into_iter()
    .enumerate()
    {
        bytes[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
    }
    bytes[48..].copy_from_slice(&entry.checksum);
    bytes
}

fn decode_directory_entry(bytes: &[u8]) -> Result<DirectoryEntry, CorpusError> {
    Ok(DirectoryEntry {
        first_sentence: read_u64(bytes, 0)?,
        sentence_count: read_u64(bytes, 8)?,
        file_offset: read_u64(bytes, 16)?,
        stored_len: read_u64(bytes, 24)?,
        raw_len: read_u64(bytes, 32)?,
        token_count: read_u64(bytes, 40)?,
        checksum: read_array(bytes, 48)?,
    })
}

fn read_u32(bytes: &[u8], offset: u64) -> Result<u32, CorpusError> {
    Ok(u32::from_le_bytes(
        slice(bytes, offset, 4)?
            .try_into()
            .map_err(|_| invalid("u32 width"))?,
    ))
}
fn read_u64(bytes: &[u8], offset: u64) -> Result<u64, CorpusError> {
    Ok(u64::from_le_bytes(
        slice(bytes, offset, 8)?
            .try_into()
            .map_err(|_| invalid("u64 width"))?,
    ))
}
fn read_u32_at(bytes: &[u8], cursor: &mut usize) -> Result<u32, CorpusError> {
    let value = u32::from_le_bytes(
        bytes
            .get(*cursor..*cursor + 4)
            .ok_or_else(|| invalid("truncated cell"))?
            .try_into()
            .map_err(|_| invalid("cell width"))?,
    );
    *cursor += 4;
    Ok(value)
}
fn read_array<const N: usize>(bytes: &[u8], offset: u64) -> Result<[u8; N], CorpusError> {
    slice(bytes, offset, N as u64)?
        .try_into()
        .map_err(|_| invalid("fixed field width"))
}
fn slice(bytes: &[u8], offset: u64, len: u64) -> Result<&[u8], CorpusError> {
    let start = usize::try_from(offset).map_err(|_| invalid("offset exceeds usize"))?;
    let len = usize::try_from(len).map_err(|_| invalid("length exceeds usize"))?;
    bytes
        .get(
            start
                ..start
                    .checked_add(len)
                    .ok_or_else(|| invalid("range overflow"))?,
        )
        .ok_or(CorpusError::Truncated {
            component: COMPONENT,
            offset,
        })
}
fn scratch_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}
fn invalid(message: impl Into<String>) -> CorpusError {
    CorpusError::InvalidFormat {
        component: COMPONENT,
        message: message.into(),
    }
}
fn truncated(offset: u64) -> CorpusError {
    CorpusError::Truncated {
        component: COMPONENT,
        offset,
    }
}

#[cfg(kani)]
mod proofs {
    use super::DirectoryEntry;

    #[kani::proof]
    fn directory_ranges_are_nonempty_and_within_the_corpus() {
        let corpus_sentence_count: u64 = kani::any();
        let entry = DirectoryEntry {
            first_sentence: kani::any(),
            sentence_count: kani::any(),
            file_offset: 0,
            stored_len: 0,
            raw_len: kani::any(),
            token_count: 0,
            checksum: [0; 32],
        };
        let end = u128::from(entry.first_sentence) + u128::from(entry.sentence_count);
        let valid = entry.sentence_count != 0
            && entry.sentence_count <= 256
            && end <= u128::from(corpus_sentence_count)
            && entry.raw_len >= 32
            && entry.raw_len <= 64 * 1024 * 1024;
        let accepted = entry.validate(corpus_sentence_count).is_ok();
        assert_eq!(accepted, valid);
        if accepted {
            let end = entry.first_sentence + entry.sentence_count;
            assert!(entry.first_sentence < end && end <= corpus_sentence_count);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lingrep_core::{
        spill::TempBudget,
        token_match::{
            AttributeKey, AttributeKind, AttributeOrdinal, AttributeValueRef, BoundTokenSentence,
            ProjectedAttributeValue, SchemaAttribute,
        },
    };

    use super::*;

    fn plan<'a>(schema: &TokenSchema, projection: &'a BoundProjection) -> BlockProjection<'a> {
        BlockProjection::bind(schema, Cow::Borrowed(projection), false).unwrap()
    }

    #[test]
    fn range_counts_and_span_inventory_decode_only_needed_blocks() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tokens");
        let schema = TokenSchema::from_keys(["text"]).unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let schema_id = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
        let identity = AnalysisIdentity::from_bytes([24; 32]);
        let mut writer =
            TokenWriter::create(&path, schema, Arc::new(TempBudget::new(1 << 20))).unwrap();
        for lengths in [[2, 1], [4, 5], [6, 7]] {
            for len in lengths {
                writer
                    .push_bound_sentence(
                        BoundTokenSentence::from_projected_values(
                            &projection,
                            len,
                            vec![Some("word".into()); len],
                        )
                        .unwrap(),
                    )
                    .unwrap();
            }
            writer.flush_block().unwrap();
        }
        writer.finish(identity).unwrap();
        let mut reader =
            PreparedTokenReader::new(TokenReader::open(&path, &identity, &schema_id).unwrap());
        assert_eq!(reader.count_tokens_in_sentences(1..5).unwrap(), 16);
        assert_eq!(reader.count_tokens_in_sentences(5..6).unwrap(), 7);
        assert_eq!(reader.count_tokens_in_sentences(0..6).unwrap(), 25);
        assert_eq!(reader.count_tokens_in_sentences(3..3).unwrap(), 0);
        assert_eq!(reader.decoded_block_count(), 2);
        assert!(reader.count_tokens_in_sentences(6..7).is_err());

        let cancelled = CancellationFlag::new();
        cancelled.cancel();
        assert!(reader.span_kind_counts(None, &cancelled).unwrap().is_none());
        assert_eq!(reader.decoded_block_count(), 2);
        let before = reader.decoded_sentence_count();
        let page = reader
            .span_kind_counts(None, &CancellationFlag::new())
            .unwrap()
            .unwrap();
        assert!(page.kinds.is_empty());
        assert_eq!(reader.decoded_block_count(), 5);
        assert_eq!(reader.decoded_sentence_count() - before, 6);
    }

    fn block_entry(raw: &[u8], sentence_count: u64, token_count: u64) -> DirectoryEntry {
        DirectoryEntry {
            first_sentence: 0,
            sentence_count,
            token_count,
            raw_len: raw.len() as u64,
            file_offset: 0,
            stored_len: 0,
            checksum: [0; 32],
        }
    }

    fn single_token_block(projection: &BoundProjection) -> (Vec<u8>, DirectoryEntry) {
        let sentence = lingrep_core::token_match::MixedTokenBuilder::new(projection, 1)
            .unwrap()
            .finish()
            .unwrap();
        let raw = encode_block(&[sentence], projection).unwrap();
        let entry = block_entry(&raw, 1, 1);
        (raw, entry)
    }

    #[test]
    fn impossible_cell_counts_are_rejected_before_projection_limits() {
        for (key, kind) in [
            ("text", AttributeKind::Scalar),
            ("feat.Number", AttributeKind::StringSet),
        ] {
            let schema = TokenSchema::new([SchemaAttribute::new(key, kind).unwrap()]).unwrap();
            let projection = schema
                .bind_projection(schema.keys().iter().cloned())
                .unwrap();
            let plan = plan(&schema, &projection);
            let (mut raw, mut entry) = single_token_block(&projection);
            assert!(
                decode_block(&raw, entry, &plan, &[0], false, Some(0))
                    .unwrap()
                    .is_empty()
            );
            let count = (BLOCK_HEADER_LEN + read_u64(&raw, 24).unwrap() + 8) as usize;
            for tokens in [2, u64::MAX] {
                entry.token_count = tokens;
                raw[16..24].copy_from_slice(&tokens.to_le_bytes());
                raw[count..count + 8].copy_from_slice(&tokens.to_le_bytes());
                assert!(
                    decode_block(&raw, entry, &plan, &[0], false, Some(0)).is_err(),
                    "{key}: {tokens}"
                );
                assert!(DecodedTables::read(&raw, entry, 1).is_err());
            }
        }
    }

    #[test]
    fn zero_width_rows_preserve_token_counts_and_still_bound_offsets() {
        let schema = TokenSchema::new([]).unwrap();
        let projection = schema
            .bind_projection(std::iter::empty::<AttributeKey>())
            .unwrap();
        let plan = plan(&schema, &projection);
        let (mut raw, mut entry) = single_token_block(&projection);
        let decoded = decode_block(&raw, entry, &plan, &[0], false, None).unwrap();
        assert_eq!(decoded[0].len(), 1);
        let flags = raw.len() - 4;
        raw[flags] = 1;
        entry.token_count = u64::MAX;
        raw[16..24].copy_from_slice(&entry.token_count.to_le_bytes());
        raw[flags - 8..flags].copy_from_slice(&entry.token_count.to_le_bytes());
        assert!(decode_block(&raw, entry, &plan, &[0], false, None).is_err());
    }

    #[test]
    fn directory_limits_apply_even_when_the_sentence_range_fits() {
        let mut entry = DirectoryEntry {
            first_sentence: 0,
            sentence_count: BLOCK_SENTENCE_LIMIT as u64,
            file_offset: HEADER_LEN,
            stored_len: 1,
            raw_len: MAX_BLOCK_RAW_BYTES,
            token_count: 0,
            checksum: [0; 32],
        };
        let corpus_sentences = entry.sentence_count + 1;
        entry.validate(corpus_sentences).unwrap();
        entry.sentence_count += 1;
        assert!(entry.validate(corpus_sentences).is_err());
        entry.sentence_count = 1;
        for len in [0, BLOCK_HEADER_LEN - 1, MAX_BLOCK_RAW_BYTES + 1, u64::MAX] {
            entry.raw_len = len;
            assert!(entry.validate(corpus_sentences).is_err());
        }
    }

    #[test]
    fn postings_finalization_rejects_invalid_token_blocks() {
        for damage in [
            "checksum",
            "oversized_raw",
            "maximum_raw",
            "unindexed_scalar",
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("tokens");
            let schema = TokenSchema::from_keys(["lemma", "text"]).unwrap();
            let schema_id = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
            let budget = Arc::new(TempBudget::new(1024 * 1024));
            let mut writer =
                TokenWriter::create_indexed(&path, schema, Arc::clone(&budget)).unwrap();
            let words = BoundTokenSentence::from_projected_values(
                &writer.full_projection,
                1,
                vec![Some("語".into()); 2],
            )
            .unwrap();
            writer.push_bound_sentence(words).unwrap();
            let mut block =
                encode_recorded_block(&writer.buffered, &writer.full_projection).unwrap();
            if damage == "checksum" {
                block.checksum[0] ^= 1;
            } else if damage == "oversized_raw" {
                block.raw_len = MAX_BLOCK_RAW_BYTES + 1;
            } else if damage == "maximum_raw" {
                block.raw_len = MAX_BLOCK_RAW_BYTES;
            } else {
                let mut raw =
                    zstd::bulk::decompress(&block.stored, block.raw_len as usize).unwrap();
                let text_index = writer
                    .full_projection
                    .keys()
                    .iter()
                    .position(|key| key.as_str() == "text")
                    .unwrap();
                let cell = (BLOCK_HEADER_LEN + read_u64(&raw, 24).unwrap() + SENTENCE_ENTRY_LEN + 4)
                    as usize
                    + text_index * 4;
                raw[cell..cell + 4].copy_from_slice(&u32::MAX.to_le_bytes());
                block.stored = zstd::bulk::compress(&raw, 3).unwrap();
                block.checksum = *blake3::hash(&block.stored).as_bytes();
            }
            let postings = writer.postings.take().unwrap();
            let mut recorder = writer.recorder.join().unwrap();
            recorder.write(block).unwrap();
            let analysis = AnalysisIdentity::from_bytes([9; 32]);
            recorder.finish(analysis).unwrap();
            drop(writer);
            let reader = TokenReader::open(&path, &analysis, &schema_id).unwrap();
            let hash = blake3::hash(&std::fs::read(&path).unwrap())
                .to_hex()
                .to_string();
            assert!(reader.verify_integrity().is_err(), "{damage}");
            let error = postings
                .finish(
                    root.path(),
                    &reader,
                    &analysis,
                    &schema_id,
                    &hash,
                    None,
                    &mut || true,
                )
                .unwrap_err();
            assert!(
                error.to_string().contains(match damage {
                    "checksum" => "block checksum mismatch",
                    "oversized_raw" => "raw length outside V1 block bounds",
                    "maximum_raw" => "decompressed block length mismatch",
                    _ => "invalid scalar string id",
                }),
                "{damage}: {error}"
            );
            assert!(!root.path().join(crate::postings::NAME).exists());
            assert_eq!(budget.used_bytes(), 0);
        }
    }

    #[test]
    fn postings_finish_without_temp_headroom_is_storage_full_and_releases_the_budget() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tokens");
        let schema = TokenSchema::from_keys(["lemma", "text"]).unwrap();
        let schema_id = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
        let budget = Arc::new(TempBudget::new(1024 * 1024));
        let mut writer = TokenWriter::create_indexed(&path, schema, Arc::clone(&budget)).unwrap();
        let words = BoundTokenSentence::from_projected_values(
            &writer.full_projection,
            1,
            vec![Some("語".into()); 2],
        )
        .unwrap();
        writer.push_bound_sentence(words).unwrap();
        let postings = writer.postings.take().unwrap();
        let analysis = AnalysisIdentity::from_bytes([9; 32]);
        writer.finish(analysis).unwrap();
        let reader = TokenReader::open(&path, &analysis, &schema_id).unwrap();
        let hash = blake3::hash(&std::fs::read(&path).unwrap())
            .to_hex()
            .to_string();
        let held = budget.reserve(budget.snapshot().headroom_bytes()).unwrap();
        let CorpusError::Io(error) = postings
            .finish(
                root.path(),
                &reader,
                &analysis,
                &schema_id,
                &hash,
                None,
                &mut || true,
            )
            .unwrap_err()
        else {
            panic!("temp capacity must retain the I/O error chain");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
        assert!(!root.path().join(crate::postings::NAME).exists());
        drop(held);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn standalone_and_uncovered_writers_do_not_capture_postings() {
        for (indexed, keys) in [(false, vec!["lemma", "text"]), (true, vec!["text"])] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("tokens");
            let schema = TokenSchema::from_keys(keys).unwrap();
            let budget = Arc::new(TempBudget::new(1024 * 1024));
            let mut writer = if indexed {
                TokenWriter::create_indexed(&path, schema, Arc::clone(&budget)).unwrap()
            } else {
                TokenWriter::create(&path, schema, Arc::clone(&budget)).unwrap()
            };
            assert!(writer.postings.is_none());
            let words = BoundTokenSentence::from_projected_values(
                &writer.full_projection,
                1,
                vec![Some("語".into()); writer.full_projection.len()],
            )
            .unwrap();
            writer.push_bound_sentence(words).unwrap();
            assert!(
                writer
                    .finish(AnalysisIdentity::from_bytes([9; 32]))
                    .unwrap()
                    .0
                    .is_none()
            );
            assert_eq!(budget.used_bytes(), 0);
        }
    }

    #[test]
    fn block_samples_ordinal_ranges_and_listed_ordinals_decode_only_their_blocks() {
        use crate::locations::LocationWriter;
        use lingrep_core::execution::CorpusSample;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tokens");
        let location_path = directory.path().join("locations");
        let schema = TokenSchema::from_keys(["text"]).unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let identity = AnalysisIdentity::from_bytes([15; 32]);
        let schema_id = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
        let budget = Arc::new(TempBudget::new(16 * 1024 * 1024));
        let mut writer = TokenWriter::create(&path, schema.clone(), Arc::clone(&budget)).unwrap();
        let mut locations = LocationWriter::create(&location_path, budget).unwrap();
        let mut ordinal = 0;
        for count in [3, 256, 7, 256, 253] {
            for _ in 0..count {
                writer
                    .push_bound_sentence(
                        BoundTokenSentence::from_projected_values(
                            &projection,
                            1,
                            vec![Some(format!("word-{ordinal}").into())],
                        )
                        .unwrap(),
                    )
                    .unwrap();
                locations
                    .append(&crate::SentenceLocation {
                        lookaround_divisions: None,
                        source_metadata: None,
                        corpus_sentence_ordinal: ordinal,
                        document_id: crate::DocumentId::new(0),
                        document_ordinal: 0,
                        document_sentence_ordinal: ordinal,
                        source_name: Arc::from("source"),
                    })
                    .unwrap();
                ordinal += 1;
            }
            writer.flush_block().unwrap();
        }
        writer.finish(identity).unwrap();
        locations.finish(identity).unwrap();
        let reader = TokenReader::open(&path, &identity, &schema_id).unwrap();
        let blocks = (0..reader.block_count)
            .map(|i| reader.directory_entry(i).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            blocks.iter().map(|b| b.first_sentence).collect::<Vec<_>>(),
            [0, 3, 259, 266, 522]
        );
        drop(reader);
        let sample = CorpusSample::new(500_000, 7).unwrap();
        let expected = blocks
            .iter()
            .filter(|b| sample.admits(b.first_sentence))
            .flat_map(|b| b.first_sentence..b.first_sentence + b.sentence_count)
            .collect::<Vec<_>>();
        assert!(!expected.is_empty() && expected.len() < ordinal as usize);
        let open = |sample| {
            PreparedSentenceSource::new_bound_deferred(
                TokenReader::open(&path, &identity, &schema_id).unwrap(),
                None,
                MappedLocations::open(&location_path, &identity).unwrap(),
                &schema,
                &projection,
            )
            .unwrap()
            .with_block_sample(sample)
        };
        let drain = |source: &mut PreparedSentenceSource, batch_size| {
            let limits = ExecutionLimits {
                max_stage_sentences: batch_size,
                ..ExecutionLimits::default()
            };
            let mut ordinals = Vec::new();
            while let Some(batch) = source.next_batch(&limits).unwrap() {
                let ExecutionBatch::BoundTokenized { sentences, .. } = batch else {
                    panic!("bound source");
                };
                assert!(!sentences.is_empty());
                ordinals.extend(sentences.iter().map(|s| s.location.corpus_sentence_ordinal));
            }
            ordinals
        };
        for batch_size in [1, 17, 1024] {
            let mut source = open(Some(sample));
            assert_eq!(drain(&mut source, batch_size), expected);
            assert_eq!(
                source.decoded_block_count(),
                blocks
                    .iter()
                    .filter(|b| sample.admits(b.first_sentence))
                    .count(),
                "batch size {batch_size}"
            );
            assert_eq!(source.decoded_sentence_count(), expected.len());
            let scope = (0..ordinal).filter(|id| id % 3 == 0).collect();
            let mut source = open(Some(sample)).with_admission(SentenceAdmission::Sentences(scope));
            assert_eq!(
                drain(&mut source, batch_size),
                expected
                    .iter()
                    .copied()
                    .filter(|id| id % 3 == 0)
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(
            drain(&mut open(CorpusSample::new(1_000_000, 7)), 1024),
            (0..ordinal).collect::<Vec<_>>()
        );
        assert!(drain(&mut open(CorpusSample::new(1, 7)), 1024).is_empty());
        let listed = [1, 2, 5, 250, 258, 259, 269, 600, 770, ordinal + 5];
        let containing = blocks
            .iter()
            .filter(|b| {
                listed
                    .iter()
                    .any(|o| (b.first_sentence..b.first_sentence + b.sentence_count).contains(o))
            })
            .count();
        for batch_size in [1, 3, 1024] {
            let mut source = open(None).with_ordinals(listed.to_vec()).unwrap();
            assert_eq!(
                drain(&mut source, batch_size),
                listed[..listed.len() - 1].to_vec()
            );
            assert_eq!(
                source.decoded_block_count(),
                containing,
                "batch size {batch_size}"
            );
            let mut source = open(None)
                .with_ordinals(listed.to_vec())
                .unwrap()
                .with_ordinal_range(255..600);
            assert_eq!(drain(&mut source, batch_size), [258, 259, 269]);
        }
        assert!(matches!(
            open(None).with_ordinals(vec![5, 2]),
            Err(CorpusError::UnsortedOrdinals)
        ));
        for (range, batch_size, decoded_blocks) in [
            (1..2, 1, 1),
            (250..270, 1024, 3),
            (250..270, 1, 3),
            (0..9_999, 1, 5),
            (770..9_999, 1024, 1),
        ] {
            let mut source = open(None).with_ordinal_range(range.clone());
            assert_eq!(
                drain(&mut source, batch_size),
                (range.start..range.end.min(ordinal)).collect::<Vec<_>>()
            );
            assert_eq!(source.decoded_block_count(), decoded_blocks, "{range:?}");
        }
        let all_ordinals = (0..ordinal).collect::<Vec<_>>();
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        );
        let mut sparse = open(None).with_ordinals(listed.to_vec()).unwrap();
        let limits = ExecutionLimits {
            max_tokenized_bytes: 2 * sparse.reader.resident_size(listed[0]).unwrap(),
            ..ExecutionLimits::default()
        };
        let mut batches = Vec::new();
        while let Some(wave) = sparse
            .run_block_wave(&limits, 1, &pool, |block| {
                Ok(block
                    .locations
                    .iter()
                    .map(|location| location.corpus_sentence_ordinal)
                    .collect::<Vec<_>>())
            })
            .unwrap()
        {
            for batch in wave {
                batches.push(batch.blocks.into_iter().flatten().collect::<Vec<_>>());
            }
        }
        assert_eq!(
            batches,
            listed[..listed.len() - 1].chunks(2).collect::<Vec<_>>()
        );
        assert_eq!(sparse.decoded_block_count(), containing);

        let mut parallel = open(None).with_decode_pool(pool);
        assert_eq!(drain(&mut parallel, 257), all_ordinals);
        assert_eq!(parallel.decoded_block_count(), blocks.len());
        let original = std::fs::read(&path).unwrap();
        for selected in [false, true] {
            let block = blocks
                .iter()
                .find(|b| sample.admits(b.first_sentence) == selected)
                .unwrap();
            let mut bytes = original.clone();
            bytes[(block.file_offset + block.stored_len / 2) as usize] ^= 1;
            std::fs::write(&path, &bytes).unwrap();
            let mut source = open(Some(sample));
            if selected {
                assert!(source.next_batch(&ExecutionLimits::default()).is_err());
                assert!(source.next_batch(&ExecutionLimits::default()).is_err());
            } else {
                assert_eq!(drain(&mut source, 1024), expected);
            }
            assert!(
                TokenReader::open(&path, &identity, &schema_id)
                    .unwrap()
                    .verify_integrity()
                    .is_err()
            );
        }
    }

    #[test]
    fn the_size_bound_counts_every_cell_and_every_value_in_it() {
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("feat.Number", AttributeKind::StringSet).unwrap(),
            SchemaAttribute::new("spacy.morph.reading", AttributeKind::StringSet).unwrap(),
        ])
        .unwrap();
        let complete = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let mixed = BoundTokenSentence::from_projected_attribute_values(
            &complete,
            2,
            vec![
                ProjectedAttributeValue::scalar("cats"),
                ProjectedAttributeValue::string_set(["Sing", "Plur", "Sing"]),
                ProjectedAttributeValue::string_set(["キャッツ"]),
                ProjectedAttributeValue::missing_scalar(),
                ProjectedAttributeValue::string_set(std::iter::empty::<&str>()),
                ProjectedAttributeValue::string_set(["ラン"]),
            ],
        )
        .unwrap();
        // Six cells; five values: "cats", "Plur", "Sing", "キャッツ" and "ラン",
        // 30 bytes of text.
        assert_eq!(
            encoded_sentence_upper_bound(&mixed, &complete).unwrap(),
            SENTENCE_ENTRY_LEN + 4 + 4 * 6 + 4 * 5 + 30
        );

        let scalars = TokenSchema::from_keys(["lemma", "text"]).unwrap();
        let complete = scalars
            .bind_projection(scalars.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_values(
            &complete,
            2,
            vec![
                Some("語".into()),
                Some("word".into()),
                None,
                Some("a".into()),
            ],
        )
        .unwrap();
        // Four cells; three values, 8 bytes of text.
        assert_eq!(
            encoded_sentence_upper_bound(&sentence, &complete).unwrap(),
            SENTENCE_ENTRY_LEN + 4 + 4 * 4 + 4 * 3 + 8
        );
    }

    fn assert_validation_parity(schema: &TokenSchema, entry: DirectoryEntry, mut raw: Vec<u8>) {
        let all = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let empty = schema
            .bind_projection(std::iter::empty::<AttributeKey>())
            .unwrap();
        let full = plan(schema, &all);
        let spans_only = plan(schema, &empty);
        let locals = (0..entry.sentence_count as usize).collect::<Vec<_>>();
        let accepts = |bytes: &[u8], plan: &BlockProjection<'_>, offsets| {
            decode_block(bytes, entry, plan, &locals, offsets, None).is_ok()
        };
        assert!(accepts(&raw, &full, true));
        assert!(accepts(&raw, &spans_only, false));
        let start = block_tables(&raw, entry, schema.keys().len())
            .unwrap()
            .annotation_bounds
            .start;
        for byte in start..raw.len() {
            raw[byte] ^= 0x80;
            assert_eq!(
                accepts(&raw, &full, true),
                accepts(&raw, &spans_only, false),
                "byte {byte}"
            );
            raw[byte] ^= 0x80;
        }
    }

    #[test]
    fn typed_mixed_rows_round_trip_deterministically_and_support_subsets() {
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("feat.Number", AttributeKind::StringSet).unwrap(),
            SchemaAttribute::new("conllu.misc", AttributeKind::StringSet).unwrap(),
        ])
        .unwrap();
        let complete = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_attribute_values(
            &complete,
            2,
            vec![
                ProjectedAttributeValue::scalar("cats"),
                ProjectedAttributeValue::string_set(["Sing", "Plur", "Sing"]),
                ProjectedAttributeValue::string_set(["Reading=キャッツ"]),
                ProjectedAttributeValue::scalar("run"),
                ProjectedAttributeValue::string_set(std::iter::empty::<&str>()),
                ProjectedAttributeValue::string_set(["Reading=ラン", "Reading=らん"]),
            ],
        )
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first.v1");
        let second = directory.path().join("second.v1");
        let analysis = AnalysisIdentity::from_bytes([9; 32]);
        for path in [&first, &second] {
            let mut writer =
                TokenWriter::create(path, schema.clone(), Arc::new(TempBudget::new(1024 * 1024)))
                    .unwrap();
            writer.push_bound_sentence(sentence.clone()).unwrap();
            writer.finish(analysis).unwrap();
        }
        assert_eq!(
            std::fs::read(&first).unwrap(),
            std::fs::read(&second).unwrap()
        );

        let schema_identity = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
        let reader = TokenReader::open(&first, &analysis, &schema_identity).unwrap();
        let entry = reader.directory_entry(0).unwrap();
        assert_validation_parity(&schema, entry, reader.load_block(entry).unwrap());
        let [raw, reading, readings] = ["conllu.misc", "misc.reading", "miscset.reading"]
            .map(|key| AttributeKey::new(key).unwrap());
        let fields = schema
            .bind_projection([reading.clone(), raw.clone(), readings.clone()])
            .unwrap();
        let rows = reader
            .decode_bound_ordinals(&[0], &fields, true, None)
            .unwrap();
        assert_eq!(rows[0].scalar_key(0, &reading), Some("キャッツ"));
        assert_eq!(rows[0].value_key(0, &raw), sentence.value_key(0, &raw));
        assert_eq!(rows[0].scalar_key(1, &reading), None);
        assert_eq!(
            rows[0].value_key(1, &readings),
            Some(AttributeValueRef::StringSet(&[
                "らん".into(),
                "ラン".into()
            ]))
        );

        let subset = schema
            .bind_projection([
                AttributeKey::new("text").unwrap(),
                AttributeKey::new("feat.Number").unwrap(),
            ])
            .unwrap();
        let decoded = reader
            .decode_bound_ordinals(&[0], &subset, true, None)
            .unwrap();
        let token = decoded[0].token(0).unwrap();
        assert_eq!(
            token.value(AttributeOrdinal::new(0)),
            Some(AttributeValueRef::Scalar("cats"))
        );
        assert_eq!(
            token.value(AttributeOrdinal::new(1)),
            Some(AttributeValueRef::StringSet(&[
                "Plur".into(),
                "Sing".into()
            ]))
        );
        assert_eq!(
            decoded[0].token(1).unwrap().value(AttributeOrdinal::new(1)),
            None
        );
        let logical = TokenSchema::new([
            SchemaAttribute::new("feat.Number", AttributeKind::StringSet).unwrap(),
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
        ])
        .unwrap();
        let target = logical
            .bind_projection(logical.keys().iter().cloned())
            .unwrap();
        let expected = decoded[0].project_onto_schema(&schema, &target).unwrap();
        assert!(
            reader
                .decode_bound_ordinals(&[0], &target, true, None)
                .is_err()
        );
        let actual = reader
            .decode_bound_ordinals_reusing(&[0], &plan(&schema, &target), true, None, None, None)
            .unwrap();
        assert_eq!(actual, [expected]);
        let wrong_kind = TokenSchema::from_keys(["feat.Number"]).unwrap();
        let wrong = wrong_kind
            .bind_projection(wrong_kind.keys().iter().cloned())
            .unwrap();
        assert!(
            reader
                .decode_bound_ordinals_reusing(&[0], &plan(&schema, &wrong), true, None, None, None)
                .is_err()
        );
        let before = reader.decoded_block_count();
        assert!(reader.sentence_attributes_bounded(0, 1).unwrap().is_none());
        assert_eq!(reader.decoded_block_count(), before);
        let full = reader
            .sentence_attributes_bounded(0, 1024 * 1024)
            .unwrap()
            .unwrap();
        assert_eq!(
            full.value_key(0, &raw),
            Some(AttributeValueRef::StringSet(&["Reading=キャッツ".into()]))
        );
        assert_eq!(
            full.scalar_key(0, &AttributeKey::new("text").unwrap()),
            Some("cats")
        );
        reader.verify_integrity().unwrap();
    }

    #[test]
    fn typed_offsets_preserve_selected_spans_and_refuse_malformed_tables() {
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("lemma", AttributeKind::Scalar).unwrap(),
        ])
        .unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let words =
            BoundTokenSentence::from_projected_values(&projection, 3, vec![Some("字".into()); 6])
                .unwrap();
        let spans = vec![
            CharSpan::new(1, 3),
            CharSpan::new(1, 3),
            CharSpan::new(5, 6),
        ];
        let words = words
            .with_spans(vec![lingrep_core::token_match::SentenceSpan {
                annotations: None,
                kind: "bunsetsu".into(),
                start: 0,
                end: 2,
                head: Some(1),
                label: Some("NP".into()),
                governor: None,
            }])
            .unwrap();
        let sentences = vec![
            words
                .clone()
                .with_char_offsets(Some(Arc::new(spans.clone()))),
            words.clone(),
            words.with_char_offsets(Some(Arc::new(spans.clone()))),
        ];
        let raw = encode_block(&sentences, &projection).unwrap();
        let entry = block_entry(&raw, 3, 9);
        let projected = schema
            .bind_projection([AttributeKey::new("text").unwrap()])
            .unwrap();
        let projected = plan(&schema, &projected);
        for char_offsets in [true, false] {
            for locals in [vec![0, 1, 2], vec![0, 2], vec![1], vec![2]] {
                let decoded =
                    decode_block(&raw, entry, &projected, &locals, char_offsets, None).unwrap();
                for (sentence, local) in decoded.iter().zip(locals) {
                    assert_eq!(sentence.spans(), sentences[local].spans());
                    for token in 0..3 {
                        assert_eq!(
                            sentence.char_span(token),
                            if char_offsets {
                                sentences[local].char_span(token)
                            } else {
                                None
                            }
                        );
                    }
                }
            }
        }
        assert_validation_parity(&schema, entry, raw.clone());
        let offset_start = (BLOCK_HEADER_LEN
            + read_u64(&raw, 24).unwrap()
            + entry.sentence_count * SENTENCE_ENTRY_LEN) as usize;
        // The first row carries three code-point intervals followed by its span table.
        let governor = offset_start + 4 + 3 * 8 + 4 + 3 * 4;
        let mut cyclic = raw.clone();
        cyclic[governor..governor + 4].copy_from_slice(&0u32.to_le_bytes());
        assert!(
            decode_block(
                &cyclic,
                entry,
                &plan(&schema, &projection),
                &[0, 1, 2],
                true,
                None
            )
            .is_err()
        );
        for (position, value) in [
            (offset_start, 4u32),
            (offset_start + 8, 0),
            (offset_start + 12, 2),
            (offset_start + 20, 0),
        ] {
            let mut malformed = raw.clone();
            malformed[position..position + 4].copy_from_slice(&value.to_le_bytes());
            for char_offsets in [true, false] {
                assert!(
                    decode_block(&malformed, entry, &projected, &[1], char_offsets, None).is_err()
                );
            }
        }
        assert!(
            decode_block(
                &raw[..offset_start + 9],
                entry,
                &projected,
                &[0],
                true,
                None
            )
            .is_err()
        );
        let bad = sentences[0]
            .clone()
            .with_char_offsets(Some(Arc::new(vec![CharSpan::new(2, 1); 3])));
        assert!(encode_block(&[bad], &projection).is_err());
    }

    #[test]
    fn scalar_decode_preserves_missing_values_and_checks_unselected_rows() {
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("lemma", AttributeKind::Scalar).unwrap(),
        ])
        .unwrap();
        let full = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let text_key = AttributeKey::new("text").unwrap();
        let lemma_key = AttributeKey::new("lemma").unwrap();
        let subset = schema.bind_projection([text_key.clone()]).unwrap();
        let row = |value: &str, lemma: Option<&str>| {
            BoundTokenSentence::from_projected_values(
                &full,
                1,
                full.keys()
                    .iter()
                    .map(|key| {
                        if key == &text_key {
                            Some(CompactString::from(value))
                        } else {
                            lemma.map(CompactString::from)
                        }
                    })
                    .collect(),
            )
            .unwrap()
        };
        let raw = encode_block(&[row("猫", None), row("犬", Some("犬"))], &full).unwrap();
        let entry = block_entry(&raw, 2, 2);
        let full = plan(&schema, &full);
        let subset = plan(&schema, &subset);
        let tables = DecodedTables::read(&raw, entry, schema.attributes().len()).unwrap();
        let mut index = vec![SentenceOffsets::default(); tables.ranges.len()];
        let decoded = decode_rows(
            &tables,
            &full,
            &[0],
            false,
            BlockRead::Build(&mut index),
            None,
        )
        .unwrap();
        assert_eq!(decoded[0].scalar_key(0, &text_key), Some("猫"));
        assert_eq!(decoded[0].scalar_key(0, &lemma_key), None);
        assert_eq!(
            decoded,
            decode_block(&raw, entry, &full, &[0], false, Some(usize::MAX)).unwrap()
        );
        let indexed = decode_rows(
            &tables,
            &subset,
            &[1],
            false,
            BlockRead::Reuse(&index),
            None,
        )
        .unwrap();
        assert_eq!(indexed[0].scalar_key(0, &text_key), Some("犬"));
        assert!(decode_block(&raw[..raw.len() - 1], entry, &subset, &[0], false, None).is_err());
        let mut broken = raw.clone();
        let unselected = raw
            .windows("犬".len())
            .position(|b| b == "犬".as_bytes())
            .unwrap();
        broken[unselected] = 0xff;
        assert!(matches!(
            decode_block(&broken, entry, &subset, &[0], false, None),
            Err(CorpusError::InvalidFormat { message, .. }) if message == "string is not UTF-8"
        ));
        let mut invalid = raw;
        let lemma_column = schema
            .keys()
            .iter()
            .position(|key| key == &lemma_key)
            .unwrap();
        let omitted_cell = invalid.len() - schema.keys().len() * 4 + lemma_column * 4;
        invalid[omitted_cell..].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_block(&invalid, entry, &subset, &[0], false, None).is_err());
    }

    #[test]
    fn scalar_projection_materializes_each_value_when_cache_slots_collide() {
        let mut cache = InlineScalarCache::new();
        let long = "長い文字列".repeat(12);
        let mut strings = vec![""; INLINE_SCALAR_CACHE_ENTRIES + 1];
        strings[0] = "名詞";
        strings[1] = &long;
        strings[INLINE_SCALAR_CACHE_ENTRIES] = "動詞";
        for (id, expected) in [
            (1, "名詞"),
            (2, long.as_str()),
            (INLINE_SCALAR_CACHE_ENTRIES as u32 + 1, "動詞"),
            (1, "名詞"),
            (2, long.as_str()),
        ] {
            assert_eq!(cache.materialize(id, &strings).as_str(), expected);
        }
    }

    #[hegel::test(test_cases = 150, derandomize = true)]
    fn sparse_block_decoding_matches_projection_of_the_original_rows(tc: hegel::TestCase) {
        use ProjectedAttributeValue as Value;
        use hegel::generators as g;

        let gap = tc.draw(g::integers::<usize>().max_value(45));
        let mut attributes = vec![
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("feat.Number", AttributeKind::StringSet).unwrap(),
        ];
        for i in 0..gap {
            attributes.push(
                SchemaAttribute::new(format!("conllu.gap{i}"), AttributeKind::StringSet).unwrap(),
            );
        }
        attributes.push(SchemaAttribute::new("dep.rel", AttributeKind::Scalar).unwrap());
        let schema = TokenSchema::new(attributes).unwrap();
        let full = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let mut sentences = Vec::new();
        let mut locals = Vec::new();
        let size = tc.draw(g::integers::<usize>().min_value(1).max_value(6));
        for local in 0..size {
            let tokens = tc.draw(g::integers::<usize>().max_value(8));
            let mut values = Vec::new();
            for _ in 0..tokens {
                let text = tc.draw(g::sampled_from(vec![
                    "猫",
                    "犬",
                    "長い語形を保持するための文字列",
                ]));
                values.push(Value::scalar(text));
                let number = tc.draw(g::sampled_from(vec![
                    vec![],
                    vec!["Sing"],
                    vec!["Plur", "Sing", "Plur"],
                ]));
                values.push(Value::string_set(number));
                values.extend((0..gap).map(|_| Value::StringSet(Vec::new())));
                values.push(if tc.draw(g::booleans()) {
                    Value::missing_scalar()
                } else {
                    Value::scalar("obj")
                });
            }
            sentences.push(
                BoundTokenSentence::from_projected_attribute_values(&full, tokens, values).unwrap(),
            );
            if tc.draw(g::booleans()) || (local + 1 == size && locals.is_empty()) {
                locals.push(local);
            }
        }
        let raw = encode_block(&sentences, &full).unwrap();
        let entry = block_entry(
            &raw,
            size as u64,
            sentences.iter().map(|s| s.len() as u64).sum(),
        );
        let tables = DecodedTables::read(&raw, entry, schema.attributes().len()).unwrap();
        let mut index = vec![SentenceOffsets::default(); tables.ranges.len()];
        decode_rows(
            &tables,
            &plan(&schema, &full),
            &[],
            false,
            BlockRead::Build(&mut index),
            None,
        )
        .unwrap();
        for mask in 1..8 {
            let target = schema
                .bind_projection(
                    [0, 1, gap + 2]
                        .into_iter()
                        .enumerate()
                        .filter(|(i, _)| mask & (1 << i) != 0)
                        .map(|(_, column)| schema.keys()[column].clone()),
                )
                .unwrap();
            let expected = locals
                .iter()
                .map(|&i| sentences[i].reproject(&target).unwrap())
                .collect::<Vec<_>>();
            let plan = plan(&schema, &target);
            for read in [BlockRead::Once(None), BlockRead::Reuse(&index)] {
                let actual = decode_rows(&tables, &plan, &locals, false, read, None).unwrap();
                assert_eq!(actual, expected, "mask {mask}, locals {locals:?}");
                for (row, original) in actual.iter().zip(&expected) {
                    assert_eq!(
                        row.resident_bytes().unwrap(),
                        original.resident_bytes().unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn indexed_decode_equals_a_full_scan_for_every_selection() {
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("lemma", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("feat.Number", AttributeKind::StringSet).unwrap(),
        ])
        .unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let row = |token: &str, number: &[&str], lemma: Option<&str>| {
            vec![
                ProjectedAttributeValue::scalar(token),
                lemma.map_or_else(
                    ProjectedAttributeValue::missing_scalar,
                    ProjectedAttributeValue::scalar,
                ),
                ProjectedAttributeValue::string_set(number.iter().copied()),
            ]
        };
        let sentence = |rows: Vec<Vec<ProjectedAttributeValue>>| {
            BoundTokenSentence::from_projected_attribute_values(
                &projection,
                rows.len(),
                rows.into_iter().flatten().collect(),
            )
            .unwrap()
        };
        let spanned = sentence(vec![
            row("猫", &["Sing"], Some("猫")),
            row("が", &[], None),
            row("鳴く", &["Sing", "Plur"], Some("鳴く")),
        ])
        .with_spans(vec![lingrep_core::token_match::SentenceSpan {
            annotations: None,
            kind: "bunsetsu".into(),
            start: 0,
            end: 2,
            head: Some(0),
            label: Some("NP".into()),
            governor: None,
        }])
        .unwrap()
        .with_char_offsets(Some(Arc::new(vec![
            CharSpan::new(0, 1),
            CharSpan::new(1, 2),
            CharSpan::new(2, 4),
        ])));
        let plain = sentence(vec![row("犬", &[], Some("犬")), row("だ", &["Plur"], None)]);
        let sentences = vec![
            sentence(vec![]),
            spanned.clone(),
            plain.clone(),
            sentence(vec![]),
            spanned,
            plain,
            sentence(vec![]),
        ];
        let raw = encode_block(&sentences, &projection).unwrap();
        let entry = block_entry(&raw, sentences.len() as u64, 10);
        let subset = schema
            .bind_projection([AttributeKey::new("feat.Number").unwrap()])
            .unwrap();
        let scalars = schema
            .bind_projection([AttributeKey::new("lemma").unwrap()])
            .unwrap();
        let tables = DecodedTables::read(&raw, entry, schema.attributes().len()).unwrap();
        for projected in [&projection, &subset, &scalars] {
            let plan = plan(&schema, projected);
            for char_offsets in [true, false] {
                let mut index = vec![SentenceOffsets::default(); tables.ranges.len()];
                decode_rows(
                    &tables,
                    &plan,
                    &[],
                    char_offsets,
                    BlockRead::Build(&mut index),
                    None,
                )
                .unwrap();
                for mask in 1..1_u32 << sentences.len() {
                    let locals = (0..sentences.len())
                        .filter(|local| mask & (1 << local) != 0)
                        .collect::<Vec<_>>();
                    let scanned =
                        decode_block(&raw, entry, &plan, &locals, char_offsets, None).unwrap();
                    let indexed = decode_rows(
                        &tables,
                        &plan,
                        &locals,
                        char_offsets,
                        BlockRead::Reuse(&index),
                        None,
                    )
                    .unwrap();
                    assert_eq!(indexed, scanned, "{locals:?}");
                    if projected == &projection && char_offsets {
                        for (decoded, &local) in scanned.iter().zip(&locals) {
                            assert_eq!(decoded, &sentences[local]);
                        }
                    }
                }
            }
        }
        let scalars = plan(&schema, &scalars);
        let mut invalid_member = raw.clone();
        let last = invalid_member.len() - 4;
        invalid_member[last..].fill(0);
        assert!(decode_block(&invalid_member, entry, &scalars, &[0], false, None).is_err());
        assert!(decode_block(&raw[..last], entry, &scalars, &[0], false, None).is_err());
    }

    /// `encode_block` walks each token row once, interning a value and writing
    /// the cell that refers to it in the same step. Two properties follow, and
    /// an artifact's identity is its bytes, so a future restructuring that
    /// breaks either one renames every prepared artifact rather than merely
    /// encoding them differently:
    ///
    /// * the string table is ordered by **first encounter** along that single
    ///   traversal — sentence, then token, then attribute ordinal, then set
    ///   member;
    /// * a repeat of a value already seen — later in the same set, under
    ///   another attribute, or in a later token — refers to the existing id
    ///   rather than adding a second entry.
    ///
    /// The row below mixes every case the traversal distinguishes: a scalar, a
    /// set, an absent scalar, an empty set, and one value shared between a set
    /// member and a later scalar. The set is authored `["Sing", "Plur",
    /// "Sing"]` and reaches the encoder as `["Plur", "Sing"]`, because the
    /// dense row deduplicates and orders set members on construction — which
    /// is why `Plur` is interned first.
    #[test]
    fn typed_block_interns_in_first_encounter_order_along_one_traversal() {
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("lemma", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("feat.Number", AttributeKind::StringSet).unwrap(),
        ])
        .unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_attribute_values(
            &projection,
            3,
            vec![
                ProjectedAttributeValue::scalar("走る"),
                ProjectedAttributeValue::scalar("走る"),
                ProjectedAttributeValue::string_set(["Sing", "Plur", "Sing"]),
                ProjectedAttributeValue::scalar("犬"),
                ProjectedAttributeValue::missing_scalar(),
                ProjectedAttributeValue::string_set(std::iter::empty::<&str>()),
                ProjectedAttributeValue::scalar("Plur"),
                ProjectedAttributeValue::scalar("走る"),
                ProjectedAttributeValue::string_set(std::iter::empty::<&str>()),
            ],
        )
        .unwrap();
        let raw = encode_block(std::slice::from_ref(&sentence), &projection).unwrap();

        let strings_len = read_u64(&raw, 24).unwrap() as usize;
        let table = decode_strings(slice(&raw, 32, strings_len as u64).unwrap()).unwrap();
        assert_eq!(table, ["走る", "Plur", "Sing", "犬"]);

        // The cells refer to that table, so decoding reproduces the row.
        let entry = block_entry(&raw, 1, 3);
        let decoded =
            decode_block(&raw, entry, &plan(&schema, &projection), &[0], true, None).unwrap();
        assert_eq!(decoded[0], sentence);
    }

    /// Blocks cross a channel to the recorder thread, so push order — the file
    /// holds blocks in push order, and each block its sentences in push order
    /// — follows from the channel being FIFO with one producer and one
    /// consumer. This writes **three** blocks rather than one, because a
    /// single-block artifact cannot observe a reordering at all.
    #[test]
    fn typed_multi_block_writes_are_ordered_and_byte_identical() {
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("lemma", AttributeKind::Scalar).unwrap(),
        ])
        .unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let sentences = (0..BLOCK_SENTENCE_LIMIT * 2 + 7)
            .map(|index| {
                BoundTokenSentence::from_projected_attribute_values(
                    &projection,
                    2,
                    vec![
                        ProjectedAttributeValue::scalar(format!("surface-{index}")),
                        ProjectedAttributeValue::scalar("共通"),
                        ProjectedAttributeValue::scalar(format!("surface-{index}-b")),
                        ProjectedAttributeValue::missing_scalar(),
                    ],
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        let directory = tempfile::tempdir().unwrap();
        let analysis = AnalysisIdentity::from_bytes([11; 32]);
        let paths = ["first.v1", "second.v1"].map(|name| directory.path().join(name));
        for path in &paths {
            let mut writer =
                TokenWriter::create(path, schema.clone(), Arc::new(TempBudget::new(1 << 20)))
                    .unwrap();
            for sentence in &sentences {
                writer.push_bound_sentence(sentence.clone()).unwrap();
            }
            writer.finish(analysis).unwrap();
        }
        assert_eq!(
            std::fs::read(&paths[0]).unwrap(),
            std::fs::read(&paths[1]).unwrap(),
        );

        let identity = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
        let reader = TokenReader::open(&paths[0], &analysis, &identity).unwrap();
        let locals = (0..sentences.len() as u64).collect::<Vec<_>>();
        let decoded = reader
            .decode_bound_ordinals(&locals, &projection, true, None)
            .unwrap();
        assert_eq!(decoded, sentences);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .thread_name(|index| format!("test-decode-pool-{index}"))
            .build()
            .unwrap();
        let parallel = reader
            .decode_bound_ordinals(&locals, &projection, true, Some(&pool))
            .unwrap();
        assert_eq!(parallel, sentences);
        reader.verify_integrity().unwrap();

        let last = reader.sentence_count() - 1;
        let before = reader.decoded_sentence_count();
        let requested = [last, u64::MAX, 0, last, 0, last];
        let rows = reader
            .decode_sentences_with_attributes(
                &pool,
                &requested,
                &[TokenAttributeIndex::Lemma, TokenAttributeIndex::Orth],
            )
            .unwrap();
        assert_eq!(reader.decoded_sentence_count() - before, 2);
        assert_eq!(rows.len(), requested.len());
        for (row, id) in rows.iter().zip(requested) {
            let expected = (id != u64::MAX).then(|| {
                TokenInfoSentence::from(vec![
                    TokenInfo::default()
                        .with_orth(format!("surface-{id}"))
                        .with_lemma("共通"),
                    TokenInfo::default().with_orth(format!("surface-{id}-b")),
                ])
            });
            assert_eq!(row, &expected);
        }

        let display = PreparedTokenReader {
            reader,
            sentence_ranges: None,
        };
        let page = display.decode_display_sentences(&pool, &[0, last]).unwrap();
        let text = schema
            .bind_projection([AttributeKey::new("text").unwrap()])
            .unwrap();
        assert_eq!(
            page,
            [
                sentences[0].reproject(&text).unwrap(),
                sentences[last as usize].reproject(&text).unwrap()
            ]
        );
        for invalid in [&[last, 0][..], &[0, 0], &[last + 1]] {
            assert!(display.decode_display_sentences(&pool, invalid).is_err());
        }
    }

    /// A failure inside the recorder has to reach the caller. It cannot be
    /// returned by the push that caused it — that push has already gone — so
    /// it surfaces at the next block boundary or at `finish`, whichever comes
    /// first. What must not happen is a silent success or a hang.
    ///
    /// The trigger is the temporary-storage budget, which the recorder charges
    /// for every residency entry it appends.
    #[test]
    fn typed_a_recorder_failure_reaches_the_caller() {
        let schema =
            TokenSchema::new([SchemaAttribute::new("text", AttributeKind::Scalar).unwrap()])
                .unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_attribute_values(
            &projection,
            1,
            vec![ProjectedAttributeValue::scalar("語")],
        )
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tokens.v1.zst");
        // Room for two residency entries, against a block of 256 sentences.
        let mut writer = TokenWriter::create(&path, schema, Arc::new(TempBudget::new(16))).unwrap();
        let mut outcome = Ok(());
        for _ in 0..=BLOCK_SENTENCE_LIMIT {
            outcome = writer.push_bound_sentence(sentence.clone());
            if outcome.is_err() {
                break;
            }
        }
        let outcome = outcome.and_then(|()| {
            writer
                .finish(AnalysisIdentity::from_bytes([5; 32]))
                .map(drop)
        });
        let error = outcome.expect_err("the exhausted budget must reach the caller");
        assert!(
            error.to_string().contains("temporary limit exceeded"),
            "expected the budget error, got: {error}"
        );
    }

    #[test]
    fn typed_reader_refuses_a_schema_identity_from_another_kind() {
        let schema =
            TokenSchema::new([
                SchemaAttribute::new("feat.Number", AttributeKind::StringSet).unwrap(),
            ])
            .unwrap();
        let scalar_schema =
            TokenSchema::new([SchemaAttribute::new("feat.Number", AttributeKind::Scalar).unwrap()])
                .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tokens.v1.zst");
        let writer =
            TokenWriter::create(&path, schema, Arc::new(TempBudget::new(1024 * 1024))).unwrap();
        writer
            .finish(AnalysisIdentity::from_bytes([3; 32]))
            .unwrap();
        let wrong = TokenSchemaIdentity::from_bytes(*scalar_schema.digest().as_bytes());
        assert!(TokenReader::open(&path, &AnalysisIdentity::from_bytes([3; 32]), &wrong).is_err());
    }

    #[test]
    fn wave_batch_limit_uses_one_small_stage_or_rounds_up_whole_batches() {
        for (workers, batch_size, expected) in [
            (1, BLOCK_SENTENCE_LIMIT, 1),
            (4, BLOCK_SENTENCE_LIMIT - 1, 1),
            (4, BLOCK_SENTENCE_LIMIT, 8),
            (4, 3 * BLOCK_SENTENCE_LIMIT, 3),
            (4, 12 * BLOCK_SENTENCE_LIMIT, 1),
        ] {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap();
            let limits = ExecutionLimits {
                max_stage_sentences: batch_size,
                ..ExecutionLimits::default()
            };
            assert_eq!(
                PreparedSentenceSource::wave_batch_limit(&limits, &pool),
                expected
            );
        }
    }

    #[test]
    fn run_block_wave_matches_next_batch_across_multi_block_waves() {
        let dir = tempfile::tempdir().unwrap();
        let tokens_path = dir.path().join("tokens.v1.zst");
        let locations_path = dir.path().join("locations.v1");
        let schema = TokenSchema::from_keys(["text", "upos"]).unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let identity = AnalysisIdentity::from_bytes([19; 32]);
        let schema_id = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
        let budget = Arc::new(TempBudget::new(16 * 1024 * 1024));

        let mut token_writer =
            TokenWriter::create(&tokens_path, schema.clone(), Arc::clone(&budget)).unwrap();
        let mut loc_writer =
            crate::locations::LocationWriter::create(&locations_path, budget).unwrap();

        let total = BLOCK_SENTENCE_LIMIT * 2 + 37;
        for doc in 0..4u64 {
            let doc_id = crate::DocumentId::new(doc + 1);
            loc_writer
                .register_document_unresolved(
                    doc_id,
                    doc,
                    Arc::from(format!("doc-{doc}.txt")),
                    doc,
                    false,
                )
                .unwrap();
        }
        let mut per_doc_ordinal = [0u64; 4];
        for i in 0..total {
            let doc = (i * 4 / total) as u64;
            let doc_id = crate::DocumentId::new(doc + 1);
            let doc_sent = per_doc_ordinal[doc as usize];
            per_doc_ordinal[doc as usize] += 1;
            let words = BoundTokenSentence::from_projected_values(
                &projection,
                2,
                vec![
                    Some(CompactString::new(format!("w{i}"))),
                    Some(CompactString::new("NOUN")),
                    Some(CompactString::new("を")),
                    Some(CompactString::new("ADP")),
                ],
            )
            .unwrap();
            token_writer.push_bound_sentence(words).unwrap();
            loc_writer
                .append(&crate::SentenceLocation {
                    corpus_sentence_ordinal: i as u64,
                    document_id: doc_id,
                    document_ordinal: doc,
                    document_sentence_ordinal: doc_sent,
                    source_name: Arc::from(format!("doc-{doc}.txt")),
                    source_metadata: None,
                    lookaround_divisions: None,
                })
                .unwrap();
        }
        token_writer.finish(identity).unwrap();
        loc_writer.finish(identity).unwrap();

        let extended = TokenSchema::new(
            schema
                .attributes()
                .iter()
                .cloned()
                .chain([
                    SchemaAttribute::new("dep.enhanced", AttributeKind::StringSet)
                        .unwrap()
                        .with_provider(AttributeProvider::EnhancedGraph),
                ]),
        )
        .unwrap();
        for logical in [&schema, &extended] {
            let projection = logical
                .bind_projection(schema.keys().iter().cloned())
                .unwrap();
            let open_source = || {
                let reader = TokenReader::open(&tokens_path, &identity, &schema_id).unwrap();
                let locations = MappedLocations::open(&locations_path, &identity).unwrap();
                PreparedSentenceSource::new_bound_deferred(
                    reader,
                    None,
                    locations,
                    logical,
                    &projection,
                )
                .unwrap()
            };

            assert_wave_parity(open_source);
            let mut source = open_source();
            let per_sentence = source.reader.resident_size(0).unwrap();
            let limits = ExecutionLimits {
                max_stage_sentences: 300,
                max_tokenized_bytes: per_sentence * 200,
                ..ExecutionLimits::default()
            };
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .build()
                .unwrap();
            let mut peaks = Vec::new();
            while let Some(batches) = source
                .run_block_wave(&limits, 1, &pool, |_| Ok(()))
                .unwrap()
            {
                peaks.extend(
                    batches
                        .into_iter()
                        .map(|batch| batch.peak_partition_bytes / per_sentence),
                );
            }
            let middle = if logical == &schema { 200 } else { 100 };
            assert_eq!(peaks, [200, middle, total - 400]);
        }
    }

    fn assert_wave_parity(open_source: impl Fn() -> PreparedSentenceSource) {
        let limits = ExecutionLimits {
            max_stage_sentences: 300,
            ..ExecutionLimits::default()
        };

        let mut reference_source = open_source();
        let mut ref_batches = Vec::new();
        while let Some(batch) = reference_source.next_batch(&limits).unwrap() {
            let ExecutionBatch::BoundTokenized { sentences, charges } = batch else {
                panic!("expected bound tokenized batch");
            };
            let charged: usize = charges.iter().sum();
            let items: Vec<_> = sentences
                .into_iter()
                .map(|s| (s.location, s.value.into_words()))
                .collect();
            ref_batches.push((charged, items));
        }

        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        let mut wave_source = open_source();
        assert!(wave_source.supports_block_local_waves());
        let mut wave_batches = Vec::new();
        while let Some(batches) = wave_source
            .run_block_wave(&limits, 2, &pool, |block| {
                Ok(block
                    .locations
                    .iter()
                    .cloned()
                    .zip(block.sentences.iter().cloned())
                    .collect::<Vec<_>>())
            })
            .unwrap()
        {
            for batch in batches {
                let items: Vec<_> = batch.blocks.into_iter().flatten().collect();
                assert_eq!(items.len(), batch.sentence_count);
                wave_batches.push((batch.charged_bytes, items));
            }
        }

        assert_eq!(wave_batches, ref_batches);
        assert_eq!(
            wave_source.admitted_documents(),
            reference_source.admitted_documents()
        );
        assert_eq!(
            wave_source.decoded_sentence_count(),
            reference_source.decoded_sentence_count()
        );

        let limits = ExecutionLimits {
            max_tokenized_bytes: 1,
            ..limits
        };
        let sparse = || {
            open_source()
                .with_ordinals(vec![7, 256, 530])
                .unwrap()
                .with_tokenized_admission(TokenizedAdmission::Omit)
        };
        let mut reference = sparse();
        assert!(reference.next_batch(&limits).unwrap().is_none());
        let mut waves = sparse();
        while let Some(batches) = waves
            .run_block_wave::<(), _>(&limits, 2, &pool, |_| panic!("omitted block published"))
            .unwrap()
        {
            assert!(batches.is_empty());
        }
        let omissions = waves.oversized_omissions().unwrap();
        assert_eq!((omissions.count, omissions.first_ordinal), (3, 7));
        assert_eq!(omissions.first_source_name.as_deref(), Some("doc-0.txt"));
        let failing = || sparse().with_tokenized_admission(TokenizedAdmission::Fail);
        for error in [
            failing().next_batch(&limits).err(),
            failing()
                .run_block_wave(&limits, 2, &pool, |_| Ok(()))
                .err(),
        ] {
            assert!(matches!(
                error,
                Some(ExecutionError::TokenizedSentenceTooLarge {
                    ordinal: 7, actual, limit: 1, source_name: Some(name),
                }) if actual == omissions.first_actual && name == "doc-0.txt"
            ));
        }
        assert_eq!(Some(omissions), reference.oversized_omissions());
    }
}
