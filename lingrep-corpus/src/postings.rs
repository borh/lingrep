use crate::{AnalysisIdentity, CorpusError, TokenSchemaIdentity, tokens::TokenReader};
use lingrep_core::{
    fsm::SentenceFilter,
    spill::{BudgetedWriter, TempBudget},
    test_scale::ScaleKnob,
    token_match::{
        AttributeKey, AttributeKind, AttributeOrdinal, BoundProjection, BoundTokenSentence,
    },
};
use memmap2::{Mmap, MmapOptions};
use rustc_hash::FxHashMap;
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    fs::{File, OpenOptions},
    io::{BufWriter, Seek, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) const NAME: &str = "postings.v1";
const MAGIC: &[u8; 8] = b"LGPOST01";
const MAX_DIRECTORY: usize = 64 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;
const ATTRIBUTES: [&str; 2] = ["lemma", "unidic.pos1"];

struct Chunk {
    offset: u64,
    stored: u64,
    raw: u64,
    count: u64,
    first: u64,
    last: u64,
    hash: [u8; 32],
}
struct Entry<C> {
    frequency: u64,
    covered_bytes: u64,
    chunks: C,
}
pub(crate) struct PostingIndex {
    map: Mmap,
    directory_start: usize,
    entries: Box<[u32]>,
    coverage: [Option<&'static str>; ATTRIBUTES.len()],
    total_bytes: u64,
    sentences: u64,
}
#[derive(Default)]
struct PendingList {
    last: u64,
    deltas: Vec<u8>,
}
const RUN_BYTES: usize = 32 * 1024 * 1024;
const VALIDATION_BLOCKS: usize = 32;
const PENDING_VALUE_BYTES: usize = 64;

fn corrupt_run() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, "postings run is corrupt")
}
fn read_delta(bytes: &[u8], at: &mut usize) -> std::io::Result<u64> {
    let mut value = 0_u64;
    let mut shift = 0;
    loop {
        let byte = *bytes.get(*at).ok_or_else(corrupt_run)?;
        *at += 1;
        if shift > 63 {
            return Err(corrupt_run());
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
        shift += 7;
    }
}
fn read_group<'a>(run: &'a [u8], at: &mut usize) -> std::io::Result<(u8, &'a [u8], &'a [u8])> {
    let attribute = *run.get(*at).ok_or_else(corrupt_run)?;
    *at += 1;
    let mut field = || {
        let len = usize::try_from(read_delta(run, at)?).map_err(|_| corrupt_run())?;
        let end = at.checked_add(len).ok_or_else(corrupt_run)?;
        let bytes = run.get(*at..end).ok_or_else(corrupt_run)?;
        *at = end;
        Ok::<_, std::io::Error>(bytes)
    };
    Ok((attribute, field()?, field()?))
}

fn invalid(message: impl Into<String>) -> CorpusError {
    CorpusError::InvalidFormat {
        component: NAME,
        message: message.into(),
    }
}
fn put(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn text(out: &mut Vec<u8>, value: &str) {
    put(out, value.len() as u64);
    out.extend_from_slice(value.as_bytes());
}
fn chunk(
    file: &mut File,
    raw: &mut Vec<u8>,
    count: u64,
    first: u64,
    last: u64,
) -> std::io::Result<Chunk> {
    let bytes = zstd::bulk::compress(raw, 3)?;
    let value = Chunk {
        offset: file.stream_position()?,
        stored: bytes.len() as u64,
        raw: raw.len() as u64,
        count,
        first,
        last,
        hash: *blake3::hash(&bytes).as_bytes(),
    };
    file.write_all(&bytes)?;
    raw.clear();
    Ok(value)
}
fn delta(out: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        out.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    out.push(value as u8);
}

pub(crate) struct PostingsBuilder {
    coverage: Vec<String>,
    attributes: Vec<AttributeOrdinal>,
    pending: Vec<FxHashMap<Box<str>, PendingList>>,
    pending_bytes: usize,
    runs: BufWriter<BudgetedWriter<File>>,
    runs_len: u64,
    run_ends: Vec<u64>,
    sentences: u64,
}

impl PostingsBuilder {
    pub(crate) fn new(
        projection: &BoundProjection,
        budget: Arc<TempBudget>,
    ) -> Result<Option<Self>, CorpusError> {
        let mut coverage = Vec::new();
        let mut attributes = Vec::new();
        for key in ATTRIBUTES {
            if let Some(ordinal) =
                projection.ordinal_for_key(&AttributeKey::new(key).expect("fixed attribute key"))
                && projection.kind(ordinal) == Some(AttributeKind::Scalar)
            {
                coverage.push(key.to_owned());
                attributes.push(ordinal);
            }
        }
        if coverage.is_empty() {
            return Ok(None);
        }
        let runs = BufWriter::new(BudgetedWriter::new(
            tempfile::tempfile()?,
            budget.reserve(0)?,
        ));
        Ok(Some(Self {
            pending: attributes.iter().map(|_| FxHashMap::default()).collect(),
            pending_bytes: 0,
            runs,
            runs_len: 0,
            run_ends: Vec::new(),
            coverage,
            attributes,
            sentences: 0,
        }))
    }

    pub(crate) fn push(&mut self, sentence: &BoundTokenSentence) -> Result<(), CorpusError> {
        for (ordinal, pending) in self.attributes.iter().zip(&mut self.pending) {
            for token in 0..sentence.len() {
                let Some(value) = sentence
                    .token(token)
                    .expect("token index is in range")
                    .get(*ordinal)
                else {
                    continue;
                };
                let list = if let Some(list) = pending.get_mut(value) {
                    list
                } else {
                    self.pending_bytes += value.len() + PENDING_VALUE_BYTES;
                    pending.entry(value.into()).or_default()
                };
                if list.last == self.sentences && !list.deltas.is_empty() {
                    continue;
                }
                let before = list.deltas.len();
                delta(&mut list.deltas, self.sentences - list.last);
                list.last = self.sentences;
                self.pending_bytes += list.deltas.len() - before;
            }
        }
        self.sentences = self
            .sentences
            .checked_add(1)
            .ok_or_else(|| invalid("sentence count overflow"))?;
        if self.pending_bytes >= ScaleKnob::PostingsRunBytes.or(RUN_BYTES) {
            self.flush_run()?;
        }
        Ok(())
    }

    fn flush_run(&mut self) -> std::io::Result<()> {
        let mut scratch = Vec::new();
        for (attribute, pending) in self.pending.iter_mut().enumerate() {
            let mut groups = pending.drain().collect::<Vec<_>>();
            groups.sort_unstable_by(|left, right| left.0.cmp(&right.0));
            for (value, list) in groups {
                scratch.clear();
                scratch.push(u8::try_from(attribute).expect("two indexed attributes fit u8"));
                delta(&mut scratch, value.len() as u64);
                scratch.extend_from_slice(value.as_bytes());
                delta(&mut scratch, list.deltas.len() as u64);
                self.runs.write_all(&scratch)?;
                self.runs.write_all(&list.deltas)?;
                self.runs_len += (scratch.len() + list.deltas.len()) as u64;
            }
        }
        self.pending_bytes = 0;
        self.run_ends.push(self.runs_len);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finish(
        self,
        root: &Path,
        reader: &TokenReader,
        analysis: &AnalysisIdentity,
        schema: &TokenSchemaIdentity,
        token_hash: &str,
        pool: Option<&rayon::ThreadPool>,
        should_continue: &mut impl FnMut() -> bool,
    ) -> Result<bool, CorpusError> {
        let mut this = self;
        this.flush_run()?;
        let Self {
            coverage,
            runs,
            run_ends,
            sentences,
            ..
        } = this;
        let (runs, _reservation) = runs
            .into_inner()
            .map_err(std::io::IntoInnerError::into_error)?
            .into_parts();
        if sentences != reader.sentence_count() {
            return Err(invalid("captured sentence count differs from token file"));
        }
        let projection = reader
            .schema()
            .bind_projection(std::iter::empty::<AttributeKey>())
            .map_err(|error| invalid(error.to_string()))?;
        let mut start = 0;
        let mut total_bytes = 0;
        let mut blocks = Vec::<(u64, u64)>::new();
        let mut batches = Vec::<std::ops::Range<u64>>::new();
        while start < reader.sentence_count() {
            if !should_continue() {
                return Ok(false);
            }
            let batch_start = start;
            for _ in 0..VALIDATION_BLOCKS {
                if start >= reader.sentence_count() {
                    break;
                }
                let (_, entry) = reader.block_for_sentence(start)?;
                total_bytes += entry.stored_len;
                start += entry.sentence_count;
                blocks.push((
                    entry.first_sentence + entry.sentence_count,
                    entry.stored_len,
                ));
            }
            batches.push(batch_start..start);
        }
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let validation = std::thread::Builder::new()
                .name("lingrep-validate".into())
                .spawn_scoped(scope, || -> Result<(), CorpusError> {
                    for batch in &batches {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let ordinals = batch.clone().collect::<Vec<_>>();
                        reader.decode_bound_ordinals(&ordinals, &projection, false, pool)?;
                    }
                    Ok(())
                })?;
            let merged = Self::merge_runs(
                root,
                reader,
                analysis,
                schema,
                token_hash,
                coverage,
                &runs,
                &run_ends,
                &blocks,
                total_bytes,
                should_continue,
            );
            if merged.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
            if let Err(error) = validation
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            {
                let _ = std::fs::remove_file(root.join(NAME));
                return Err(error);
            }
            merged
        })
    }

    /// Merges the sorted runs into the postings file under `root`. Returns
    /// `false`, leaving no file, when the directory would exceed its limit.
    #[allow(clippy::too_many_arguments)]
    fn merge_runs(
        root: &Path,
        reader: &TokenReader,
        analysis: &AnalysisIdentity,
        schema: &TokenSchemaIdentity,
        token_hash: &str,
        coverage: Vec<String>,
        runs: &File,
        run_ends: &[u64],
        blocks: &[(u64, u64)],
        total_bytes: u64,
        should_continue: &mut impl FnMut() -> bool,
    ) -> Result<bool, CorpusError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(NAME))?;
        file.write_all(MAGIC)?;
        let mut entries = Vec::<((String, String), Entry<Vec<Chunk>>)>::new();
        let mut raw = Vec::new();
        let mut previous = 0_u64;
        let mut first = 0;
        let mut count = 0;
        let mut block_end = None;
        let mut directory_charge = 256;
        let mut emit = |attribute: u8, value: &str, sentence: u64| {
            if !should_continue() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "postings build cancelled",
                ));
            }
            let attribute = coverage.get(usize::from(attribute)).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "posting attribute is outside coverage",
                )
            })?;
            if !entries
                .last()
                .is_some_and(|(group, _)| group.0 == *attribute && group.1 == value)
            {
                if count != 0 {
                    entries
                        .last_mut()
                        .expect("current entry")
                        .1
                        .chunks
                        .push(chunk(&mut file, &mut raw, count, first, previous)?);
                }
                let group = (attribute.clone(), value.to_owned());
                directory_charge += group.0.len() + group.1.len() + 128;
                if directory_charge > MAX_DIRECTORY {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::FileTooLarge,
                        "postings directory exceeds 64 MiB",
                    ));
                }
                entries.push((
                    group,
                    Entry {
                        frequency: 0,
                        covered_bytes: 0,
                        chunks: Vec::new(),
                    },
                ));
                previous = 0;
                count = 0;
                block_end = None;
            }
            let entry = &mut entries.last_mut().expect("current entry").1;
            if raw.len() >= CHUNK {
                entry
                    .chunks
                    .push(chunk(&mut file, &mut raw, count, first, previous)?);
                directory_charge += 80;
                if directory_charge > MAX_DIRECTORY {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::FileTooLarge,
                        "postings directory exceeds 64 MiB",
                    ));
                }
                previous = 0;
                count = 0;
            }
            if count == 0 {
                first = sentence;
            }
            delta(&mut raw, sentence - previous);
            previous = sentence;
            count += 1;
            entry.frequency += 1;
            if block_end.is_none_or(|end| sentence >= end) {
                let (end, stored_len) = *blocks
                    .get(blocks.partition_point(|(end, _)| *end <= sentence))
                    .ok_or_else(corrupt_run)?;
                block_end = Some(end);
                entry.covered_bytes += stored_len;
            }
            Ok(())
        };
        let sorted_result = (|| -> std::io::Result<()> {
            if run_ends.last().is_none_or(|end| *end == 0) {
                return Ok(());
            }
            // SAFETY: All writes to this private run file finish before the merge maps it.
            let map = unsafe { MmapOptions::new().map(runs)? };
            let mut ends = Vec::with_capacity(run_ends.len());
            let mut heap = BinaryHeap::new();
            let mut start = 0;
            for (run, end) in run_ends.iter().enumerate() {
                let end = usize::try_from(*end).map_err(|_| corrupt_run())?;
                let bytes = map.get(..end).ok_or_else(corrupt_run)?;
                if start < end {
                    let mut at = start;
                    let (attribute, value, deltas) = read_group(bytes, &mut at)?;
                    heap.push(Reverse((attribute, value, run, deltas, at)));
                }
                ends.push(end);
                start = end;
            }
            while let Some(Reverse((attribute, value, run, deltas, mut at))) = heap.pop() {
                let value = std::str::from_utf8(value).map_err(|_| corrupt_run())?;
                let mut sentence = 0;
                let mut cursor = 0;
                while cursor < deltas.len() {
                    sentence += read_delta(deltas, &mut cursor)?;
                    emit(attribute, value, sentence)?;
                }
                if at < ends[run] {
                    let (attribute, value, deltas) = read_group(&map[..ends[run]], &mut at)?;
                    heap.push(Reverse((attribute, value, run, deltas, at)));
                }
            }
            Ok(())
        })();
        if let Err(error) = sorted_result {
            if error.kind() == std::io::ErrorKind::FileTooLarge {
                drop(file);
                std::fs::remove_file(root.join(NAME))?;
                return Ok(false);
            }
            return Err(error.into());
        }
        if count != 0 {
            entries
                .last_mut()
                .expect("current entry")
                .1
                .chunks
                .push(chunk(&mut file, &mut raw, count, first, previous)?);
        }
        let mut directory = Vec::new();
        directory.extend_from_slice(analysis.as_bytes());
        directory.extend_from_slice(schema.as_bytes());
        directory.extend_from_slice(
            blake3::Hash::from_hex(token_hash)
                .map_err(|e| invalid(e.to_string()))?
                .as_bytes(),
        );
        put(&mut directory, reader.sentence_count());
        put(&mut directory, total_bytes);
        put(&mut directory, coverage.len() as u64);
        for key in coverage {
            text(&mut directory, &key);
        }
        put(&mut directory, entries.len() as u64);
        for ((attribute, value), entry) in entries {
            text(&mut directory, &attribute);
            text(&mut directory, &value);
            put(&mut directory, entry.frequency);
            put(&mut directory, entry.covered_bytes);
            put(&mut directory, entry.chunks.len() as u64);
            for c in entry.chunks {
                for n in [c.offset, c.stored, c.raw, c.count, c.first, c.last] {
                    put(&mut directory, n);
                }
                directory.extend_from_slice(&c.hash);
            }
            if directory.len() > MAX_DIRECTORY {
                drop(file);
                std::fs::remove_file(root.join(NAME))?;
                return Ok(false);
            }
        }
        file.write_all(&directory)?;
        file.write_all(&(directory.len() as u64).to_le_bytes())?;
        file.write_all(blake3::hash(&directory).as_bytes())?;
        file.write_all(MAGIC)?;
        file.sync_all()?;
        Ok(true)
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}
impl<'a> Cursor<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], CorpusError> {
        let end = self
            .at
            .checked_add(n)
            .ok_or_else(|| invalid("directory range overflow"))?;
        let value = self
            .data
            .get(self.at..end)
            .ok_or_else(|| invalid("truncated directory"))?;
        self.at = end;
        Ok(value)
    }
    fn number(&mut self) -> Result<u64, CorpusError> {
        Ok(u64::from_le_bytes(
            self.bytes(8)?.try_into().map_err(|_| invalid("integer"))?,
        ))
    }
    fn string(&mut self) -> Result<&'a str, CorpusError> {
        let n = self.number()?;
        if n > MAX_DIRECTORY as u64 {
            return Err(invalid("directory string too large"));
        }
        std::str::from_utf8(self.bytes(n as usize)?).map_err(|_| invalid("directory UTF-8"))
    }

    fn key(&mut self) -> Result<(&'a str, &'a str), CorpusError> {
        Ok((self.string()?, self.string()?))
    }

    fn entry(&mut self) -> Result<Entry<ChunkList>, CorpusError> {
        Ok(Entry {
            frequency: self.number()?,
            covered_bytes: self.number()?,
            chunks: ChunkList {
                remaining: self.number()?,
                at: self.at,
            },
        })
    }

    fn chunk(&mut self) -> Result<Chunk, CorpusError> {
        Ok(Chunk {
            offset: self.number()?,
            stored: self.number()?,
            raw: self.number()?,
            count: self.number()?,
            first: self.number()?,
            last: self.number()?,
            hash: self
                .bytes(32)?
                .try_into()
                .map_err(|_| invalid("chunk hash"))?,
        })
    }
}

#[derive(Default, Clone, Copy)]
struct ChunkList {
    at: usize,
    remaining: u64,
}

impl ChunkList {
    fn next(&mut self, index: &PostingIndex) -> Option<Chunk> {
        if self.remaining == 0 {
            return None;
        }
        let mut cursor = index.cursor(self.at);
        let chunk = cursor.chunk().expect("validated chunk descriptor");
        self.at = cursor.at;
        self.remaining -= 1;
        Some(chunk)
    }

    fn iter(mut self, index: &PostingIndex) -> impl Iterator<Item = Chunk> {
        std::iter::from_fn(move || self.next(index))
    }
}

impl PostingIndex {
    pub(crate) fn open(
        path: &Path,
        analysis: &AnalysisIdentity,
        schema: &TokenSchemaIdentity,
        token_hash: &str,
        sentences: u64,
    ) -> Result<Self, CorpusError> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        if len < 56 {
            return Err(invalid("truncated index"));
        }
        // SAFETY: The corpus contract requires immutable component bytes for this mapping's lifetime.
        let map = unsafe { MmapOptions::new().map(&file)? };
        if &map[..8] != MAGIC || &map[map.len() - 8..] != MAGIC {
            return Err(invalid("postings magic"));
        }
        let footer = map.len() - 48;
        let size = u64::from_le_bytes(
            map[footer..footer + 8]
                .try_into()
                .map_err(|_| invalid("footer"))?,
        );
        if size > MAX_DIRECTORY as u64 || size > footer as u64 - 8 {
            return Err(invalid("directory bound"));
        }
        let offset = footer - size as usize;
        let data = &map[offset..footer];
        if blake3::hash(data).as_bytes() != &map[footer + 8..footer + 40] {
            return Err(invalid("directory checksum"));
        }
        let mut c = Cursor { data, at: 0 };
        if c.bytes(32)? != analysis.as_bytes()
            || c.bytes(32)? != schema.as_bytes()
            || c.bytes(32)?
                != blake3::Hash::from_hex(token_hash)
                    .map_err(|e| invalid(e.to_string()))?
                    .as_bytes()
            || c.number()? != sentences
        {
            return Err(invalid("postings identity differs from tokens"));
        }
        let total_bytes = c.number()?;
        let n = c.number()?;
        if n == 0 || n > ATTRIBUTES.len() as u64 {
            return Err(invalid("coverage count"));
        }
        let mut coverage = [None; ATTRIBUTES.len()];
        for slot in 0..n as usize {
            let key = c.string()?;
            let attribute = ATTRIBUTES
                .into_iter()
                .find(|&value| value == key)
                .ok_or_else(|| invalid("coverage"))?;
            if coverage.contains(&Some(attribute)) {
                return Err(invalid("coverage"));
            }
            coverage[slot] = Some(attribute);
        }
        let count = c.number()?;
        if count > MAX_DIRECTORY as u64 / 40 {
            return Err(invalid("entry count"));
        }
        let mut entries = Vec::with_capacity((count as usize).min(data.len() / 40));
        let mut next_payload = 8;
        let mut previous = None;
        for _ in 0..count {
            entries.push(u32::try_from(c.at).map_err(|_| invalid("directory bound"))?);
            let key = c.key()?;
            if !coverage.contains(&Some(key.0)) || previous.is_some_and(|prior| prior >= key) {
                return Err(invalid("vocabulary ordering/coverage"));
            }
            previous = Some(key);
            let Entry {
                frequency,
                covered_bytes,
                chunks,
            } = c.entry()?;
            let n = chunks.remaining;
            if frequency == 0
                || frequency > sentences
                || covered_bytes == 0
                || covered_bytes > total_bytes
                || n == 0
                || n > frequency
            {
                return Err(invalid("frequency or list count"));
            }
            let mut seen = 0_u64;
            let mut last = None;
            for _ in 0..n {
                let chunk = c.chunk()?;
                if chunk.offset != next_payload
                    || chunk.stored == 0
                    || chunk.stored > (2 * CHUNK) as u64
                    || chunk.raw > (CHUNK + 10) as u64
                    || chunk.count == 0
                    || chunk.count > chunk.raw
                    || chunk.first > chunk.last
                    || chunk.last >= sentences
                    || last.is_some_and(|last| last >= chunk.first)
                {
                    return Err(invalid("chunk range/count"));
                }
                next_payload = chunk
                    .offset
                    .checked_add(chunk.stored)
                    .ok_or_else(|| invalid("chunk offset overflow"))?;
                if next_payload > offset as u64 {
                    return Err(invalid("chunk outside payload"));
                }
                last = Some(chunk.last);
                seen = seen
                    .checked_add(chunk.count)
                    .ok_or_else(|| invalid("posting count overflow"))?;
            }
            if seen != frequency {
                return Err(invalid("incomplete posting list"));
            }
        }
        if c.at != data.len() || next_payload != offset as u64 {
            return Err(invalid("unaccounted index bytes"));
        }
        #[cfg(feature = "bench-instrumentation")]
        lingrep_core::pipeline_work::add(
            lingrep_core::pipeline_work::Counter::PostingsDirectoryHeapBytes,
            std::mem::size_of_val(entries.as_slice()),
        );
        Ok(Self {
            map,
            directory_start: offset,
            entries: entries.into_boxed_slice(),
            coverage,
            total_bytes,
            sentences,
        })
    }

    fn cursor(&self, at: usize) -> Cursor<'_> {
        Cursor {
            data: &self.map[self.directory_start..self.map.len() - 48],
            at,
        }
    }

    fn entry_at(&self, offset: u32) -> Entry<ChunkList> {
        let mut cursor = self.cursor(offset as usize);
        cursor.key().expect("validated vocabulary key");
        cursor.entry().expect("validated posting entry")
    }

    fn entry(&self, key: (&str, &str)) -> Option<Entry<ChunkList>> {
        self.entries
            .binary_search_by(|&offset| {
                self.cursor(offset as usize)
                    .key()
                    .expect("validated vocabulary key")
                    .cmp(&key)
            })
            .ok()
            .map(|index| self.entry_at(self.entries[index]))
    }

    fn decode(&self, chunk: &Chunk) -> Result<Vec<u64>, CorpusError> {
        let bytes = &self.map[chunk.offset as usize..(chunk.offset + chunk.stored) as usize];
        if blake3::hash(bytes).as_bytes() != &chunk.hash {
            return Err(invalid("posting chunk checksum"));
        }
        let raw = zstd::bulk::decompress(bytes, chunk.raw as usize)?;
        if raw.len() as u64 != chunk.raw {
            return Err(invalid("posting raw length"));
        }
        let mut values = Vec::new();
        let mut at = 0;
        let mut previous = 0_u64;
        while at < raw.len() {
            let mut value = 0_u64;
            let mut shift = 0;
            loop {
                let b = *raw.get(at).ok_or_else(|| invalid("truncated delta"))?;
                at += 1;
                if shift > 63 || (shift == 63 && b > 1) {
                    return Err(invalid("delta overflow"));
                }
                value |= u64::from(b & 127) << shift;
                if b & 128 == 0 {
                    break;
                }
                shift += 7;
            }
            let ordinal = previous
                .checked_add(value)
                .ok_or_else(|| invalid("ordinal overflow"))?;
            if ordinal >= self.sentences || (!values.is_empty() && ordinal <= previous) {
                return Err(invalid("posting order"));
            }
            values.push(ordinal);
            previous = ordinal;
        }
        if values.len() as u64 != chunk.count
            || values.first() != Some(&chunk.first)
            || values.last() != Some(&chunk.last)
        {
            return Err(invalid("posting chunk coverage"));
        }
        Ok(values)
    }
    pub(crate) fn intersect_candidates(
        self: &Arc<Self>,
        filter: &SentenceFilter,
        cheaper: impl FnOnce(&[u64], u64) -> bool,
    ) -> Option<Candidates> {
        const MAX_DECODED_ORDINALS: u64 = 262_144;
        const MAX_POSTING_BYTES: u64 = 128 * 1024;

        let [clause] = filter.clauses() else {
            return None;
        };
        let [left, right] = clause.as_ref() else {
            return None;
        };
        let entry = |term: &lingrep_core::fsm::SentenceFilterTerm| {
            self.entry((term.attribute().as_str(), term.value()))
        };
        let (left, right) = (entry(left)?, entry(right)?);
        let incumbent_cost = left
            .covered_bytes
            .min(right.covered_bytes)
            .min(self.total_bytes);
        if left.frequency.checked_add(right.frequency)? > MAX_DECODED_ORDINALS {
            return None;
        }
        let stored = left
            .chunks
            .iter(self)
            .chain(right.chunks.iter(self))
            .map(|chunk| chunk.stored)
            .sum::<u64>();
        if stored > MAX_POSTING_BYTES || stored > incumbent_cost / 16 {
            return None;
        }
        let load = |entry: Entry<ChunkList>| -> Option<Vec<u64>> {
            let mut values = Vec::with_capacity(entry.frequency as usize);
            for chunk in entry.chunks.iter(self) {
                values.extend(self.decode(&chunk).ok()?);
            }
            Some(values)
        };
        let values = intersect(&load(left)?, &load(right)?);
        if !cheaper(&values, incumbent_cost - stored) {
            return None;
        }
        Some(Candidates {
            index: Arc::clone(self),
            lists: vec![ListCursor {
                chunks: ChunkList::default(),
                values,
                at: 0,
            }],
            next: None,
        })
    }

    pub(crate) fn candidates(
        self: &Arc<Self>,
        filter: &SentenceFilter,
    ) -> Result<Option<Candidates>, CorpusError> {
        let mut selected = Vec::new();
        let mut total = 0_u64;
        'clauses: for clause in filter.clauses() {
            let mut best = None;
            for term in clause {
                if !self.coverage.contains(&Some(term.attribute().as_str())) {
                    return Ok(None);
                }
                let key = (term.attribute().as_str(), term.value());
                let Some(entry) = self.entry(key) else {
                    continue 'clauses;
                };
                if best
                    .as_ref()
                    .is_none_or(|(_, cost)| entry.covered_bytes < *cost)
                {
                    best = Some((entry.chunks, entry.covered_bytes));
                }
            }
            let Some((chunks, cost)) = best else {
                return Ok(None);
            };
            total = total.saturating_add(cost);
            selected.push(chunks);
        }
        if self.total_bytes != 0 && total >= self.total_bytes.div_ceil(2) {
            return Ok(None);
        }
        selected.sort_unstable_by_key(|chunks| chunks.at);
        selected.dedup_by_key(|chunks| chunks.at);
        let lists = selected
            .into_iter()
            .map(|chunks| ListCursor {
                chunks,
                values: Vec::new(),
                at: 0,
            })
            .collect();
        Ok(Some(Candidates {
            index: Arc::clone(self),
            lists,
            next: None,
        }))
    }
    pub(crate) fn verify(&self) -> Result<(), CorpusError> {
        for &offset in &self.entries {
            for chunk in self.entry_at(offset).chunks.iter(self) {
                self.decode(&chunk)?;
            }
        }
        Ok(())
    }
}
fn intersect<'a>(mut left: &'a [u64], mut right: &'a [u64]) -> Vec<u64> {
    if left.len() > right.len() {
        std::mem::swap(&mut left, &mut right);
    }
    let mut result = Vec::new();
    if left.len() < right.len() / 8 {
        for &value in left {
            right = &right[right.partition_point(|candidate| *candidate < value)..];
            let Some(&next) = right.first() else { break };
            if next == value {
                result.push(value);
                right = &right[1..];
            }
        }
        return result;
    }
    while let (Some(&a), Some(&b)) = (left.first(), right.first()) {
        if a <= b {
            left = &left[1..];
        }
        if b <= a {
            right = &right[1..];
        }
        if a == b {
            result.push(a);
        }
    }
    result
}

struct ListCursor {
    chunks: ChunkList,
    values: Vec<u64>,
    at: usize,
}
pub(crate) struct Candidates {
    index: Arc<PostingIndex>,
    lists: Vec<ListCursor>,
    // The outer None means the lists have not been read. The inner None means
    // every list is exhausted.
    next: Option<Option<u64>>,
}
impl Candidates {
    pub(crate) fn contains(&mut self, ordinal: u64) -> Result<bool, CorpusError> {
        if let Some(next) = self.next
            && next.is_none_or(|candidate| ordinal <= candidate)
        {
            return Ok(next == Some(ordinal));
        }
        let mut next = None;
        for list in &mut self.lists {
            loop {
                while list.at < list.values.len() && list.values[list.at] < ordinal {
                    list.at += 1;
                }
                if list.at < list.values.len() {
                    let candidate = list.values[list.at];
                    next = Some(next.map_or(candidate, |previous: u64| previous.min(candidate)));
                    break;
                }
                let mut chunks = list.chunks;
                let Some(chunk) = chunks.next(&self.index) else {
                    break;
                };
                list.values = self.index.decode(&chunk)?;
                list.chunks = chunks;
                list.at = 0;
            }
        }
        self.next = Some(next);
        Ok(next == Some(ordinal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::TokenWriter;
    use lingrep_core::{
        fsm::{BoundCatalog, FsmBuilder, PatternSource},
        token_match::{BoundTokenSentence, TokenSchema},
    };

    fn query(schema: &TokenSchema, body: &str) -> BoundCatalog {
        let mut builder = FsmBuilder::new();
        builder
            .add_document(PatternSource::named("query.lx", body))
            .unwrap();
        builder.build().unwrap().matcher.bind(schema).unwrap()
    }

    #[test]
    fn posting_intersection_preserves_sorted_common_ordinals_for_both_searches() {
        assert_eq!(intersect(&[1, 5, 9, 20], &[0, 5, 8, 9]), [5, 9]);
        let dense = (0..200).step_by(2).collect::<Vec<_>>();
        assert_eq!(intersect(&dense, &[0, 9, 198, 220]), [0, 198]);
        assert!(intersect(&[], &dense).is_empty());
    }

    #[test]
    fn postings_bytes_cover_empty_sentences_spilled_runs_and_chunk_boundaries() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tokens");
        let schema = TokenSchema::from_keys(["lemma", "text", "unidic.pos1", "upos"]).unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let analysis = AnalysisIdentity::from_bytes([9; 32]);
        let schema_id = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
        let budget = Arc::new(TempBudget::new(16 * 1024 * 1024));
        let mut writer = TokenWriter::create_indexed(&path, schema, Arc::clone(&budget)).unwrap();
        for ordinal in 0..70_000 {
            let tokens = if ordinal == 0 { 0 } else { 2 };
            let lemma = match ordinal {
                1 => None,
                100 => Some("長".repeat(50).into()),
                257 => Some("rare".into()),
                _ => Some("common".into()),
            };
            let values = (0..tokens)
                .flat_map(|_| {
                    projection.keys().iter().map(|key| match key.as_str() {
                        "lemma" => lemma.clone(),
                        "unidic.pos1" => Some("名詞".into()),
                        "text" => Some("日本語".into()),
                        _ => None,
                    })
                })
                .collect();
            writer
                .push_bound_sentence(
                    BoundTokenSentence::from_projected_values(&projection, tokens, values).unwrap(),
                )
                .unwrap();
        }
        let (postings, pool) = writer.finish(analysis).unwrap();
        let postings = postings.unwrap();
        let reader = TokenReader::open(&path, &analysis, &schema_id).unwrap();
        let hash = blake3::hash(&std::fs::read(&path).unwrap())
            .to_hex()
            .to_string();
        assert!(
            postings
                .finish(
                    root.path(),
                    &reader,
                    &analysis,
                    &schema_id,
                    &hash,
                    Some(&pool),
                    &mut || true
                )
                .unwrap()
        );
        assert!(budget.peak_used_bytes() > 0);
        assert_eq!(budget.used_bytes(), 0);
        let index = PostingIndex::open(
            &root.path().join(NAME),
            &analysis,
            &schema_id,
            &hash,
            70_000,
        )
        .unwrap();
        index.verify().unwrap();
        let common = index.entry(("lemma", "common")).unwrap();
        assert_eq!(common.frequency, 69_996);
        assert_eq!(common.chunks.remaining, 2);
        let ordinals = common
            .chunks
            .iter(&index)
            .flat_map(|chunk| index.decode(&chunk).unwrap());
        assert!(ordinals.eq((2..70_000).filter(|&n| n != 100 && n != 257)));
        assert_eq!(common.covered_bytes, index.total_bytes);
        assert_eq!(
            blake3::hash(&std::fs::read(root.path().join(NAME)).unwrap())
                .to_hex()
                .as_str(),
            "9c48c37c029b5bd923afddc33cd5925c6f3870ce9cadd05f57cd6363ac42f10a"
        );
    }

    #[test]
    fn a_value_repeated_in_a_sentence_is_posted_once() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tokens");
        let schema = TokenSchema::from_keys(["lemma", "text"]).unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let analysis = AnalysisIdentity::from_bytes([9; 32]);
        let schema_id = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
        let budget = Arc::new(TempBudget::new(16 * 1024 * 1024));
        let mut writer = TokenWriter::create_indexed(&path, schema, Arc::clone(&budget)).unwrap();
        for lemmas in [vec!["a", "a"], vec!["b"], vec!["a", "b", "a", "b"]] {
            let values = lemmas
                .iter()
                .flat_map(|lemma| {
                    projection.keys().iter().map(|key| match key.as_str() {
                        "lemma" => Some((*lemma).into()),
                        _ => Some("語".into()),
                    })
                })
                .collect();
            writer
                .push_bound_sentence(
                    BoundTokenSentence::from_projected_values(&projection, lemmas.len(), values)
                        .unwrap(),
                )
                .unwrap();
        }
        let (postings, pool) = writer.finish(analysis).unwrap();
        let reader = TokenReader::open(&path, &analysis, &schema_id).unwrap();
        let hash = blake3::hash(&std::fs::read(&path).unwrap())
            .to_hex()
            .to_string();
        assert!(
            postings
                .unwrap()
                .finish(
                    root.path(),
                    &reader,
                    &analysis,
                    &schema_id,
                    &hash,
                    Some(&pool),
                    &mut || true
                )
                .unwrap()
        );
        let index =
            PostingIndex::open(&root.path().join(NAME), &analysis, &schema_id, &hash, 3).unwrap();
        index.verify().unwrap();
        for (lemma, sentences) in [("a", 2), ("b", 2)] {
            let entry = index.entry(("lemma", lemma)).unwrap();
            assert_eq!(entry.frequency, sentences, "{lemma}");
        }
    }

    #[test]
    fn indexed_attributes_keep_their_names_across_projection_subsets() {
        for keys in [
            vec!["unidic.pos1"],
            vec!["lemma"],
            vec!["unidic.pos1", "lemma"],
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("tokens");
            let schema = TokenSchema::from_keys(keys.iter().copied().chain(["text"])).unwrap();
            let projection = schema
                .bind_projection(schema.keys().iter().cloned())
                .unwrap();
            let analysis = AnalysisIdentity::from_bytes([9; 32]);
            let schema_id = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
            let budget = Arc::new(TempBudget::new(16 * 1024 * 1024));
            let mut writer =
                TokenWriter::create_indexed(&path, schema.clone(), Arc::clone(&budget)).unwrap();
            let values = projection
                .keys()
                .iter()
                .map(|key| Some(key.as_str().into()))
                .collect();
            writer
                .push_bound_sentence(
                    BoundTokenSentence::from_projected_values(&projection, 1, values).unwrap(),
                )
                .unwrap();
            let (postings, pool) = writer.finish(analysis).unwrap();
            let postings = postings.unwrap();
            let reader = TokenReader::open(&path, &analysis, &schema_id).unwrap();
            let hash = blake3::hash(&std::fs::read(&path).unwrap())
                .to_hex()
                .to_string();
            assert!(
                postings
                    .finish(
                        root.path(),
                        &reader,
                        &analysis,
                        &schema_id,
                        &hash,
                        Some(&pool),
                        &mut || true
                    )
                    .unwrap()
            );
            let index =
                PostingIndex::open(&root.path().join(NAME), &analysis, &schema_id, &hash, 1)
                    .unwrap();
            index.verify().unwrap();
            assert_eq!(index.entries.len(), keys.len());
            for key in keys {
                assert_eq!(index.entry((key, key)).unwrap().frequency, 1);
            }
        }
    }

    #[test]
    fn lists_preserve_rare_or_candidates_and_common_terms_fall_back_before_decode() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tokens");
        let schema = TokenSchema::from_keys(["lemma"]).unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let analysis = AnalysisIdentity::from_bytes([4; 32]);
        let schema_id = TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes());
        let budget = Arc::new(TempBudget::new(16 * 1024 * 1024));
        let mut writer =
            TokenWriter::create_indexed(&path, schema.clone(), Arc::clone(&budget)).unwrap();
        for ordinal in 0..2048 {
            let value = match ordinal {
                17 => "rare",
                1800 => "other",
                _ => "common",
            };
            let mut values = vec![Some(value.into()); if ordinal == 17 { 3 } else { 1 }];
            values.push(Some(format!("unique-{ordinal}").into()));
            writer
                .push_bound_sentence(
                    BoundTokenSentence::from_projected_values(&projection, values.len(), values)
                        .unwrap(),
                )
                .unwrap();
        }
        let (postings, pool) = writer.finish(analysis).unwrap();
        let postings = postings.unwrap();
        let reader = TokenReader::open(&path, &analysis, &schema_id).unwrap();
        let hash = blake3::hash(&std::fs::read(&path).unwrap())
            .to_hex()
            .to_string();
        assert!(
            postings
                .finish(
                    root.path(),
                    &reader,
                    &analysis,
                    &schema_id,
                    &hash,
                    Some(&pool),
                    &mut || true
                )
                .unwrap()
        );
        let index = Arc::new(
            PostingIndex::open(&root.path().join(NAME), &analysis, &schema_id, &hash, 2048)
                .unwrap(),
        );
        index.verify().unwrap();
        for ordinal in 0..2048 {
            let item = index
                .entry(("lemma", &format!("unique-{ordinal}")))
                .unwrap();
            assert_eq!(item.frequency, 1);
            assert_eq!(item.chunks.iter(&index).next().unwrap().first, ordinal);
        }
        assert_eq!(index.entries.len(), 2051);
        assert!(std::mem::size_of_val(&*index.entries) <= 4 * index.entries.len());
        let rare_key = ("lemma", "rare");
        assert_eq!(index.entry(rare_key).unwrap().frequency, 1);
        let mut damaged = std::fs::read(root.path().join(NAME)).unwrap();
        let mut rare = index.entry(rare_key).unwrap();
        damaged[rare.chunks.next(&index).unwrap().offset as usize] ^= 1;
        std::fs::write(root.path().join("damaged-selected"), damaged).unwrap();
        let selected_index = Arc::new(
            PostingIndex::open(
                &root.path().join("damaged-selected"),
                &analysis,
                &schema_id,
                &hash,
                2048,
            )
            .unwrap(),
        );
        let rare = query(&schema, "p := [lemma=rare].");
        let mut selected = selected_index
            .candidates(rare.sentence_filter().unwrap())
            .unwrap()
            .unwrap();
        assert!(selected.contains(0).is_err());
        assert!(selected.contains(17).is_err());
        let bound = query(&schema, "p := [lemma=rare] | [lemma=other].");
        let mut candidates = index
            .candidates(bound.sentence_filter().unwrap())
            .unwrap()
            .unwrap();
        let selected = (0..2048)
            .filter(|ordinal| candidates.contains(*ordinal).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(selected, [17, 1800]);
        let conjunctive = query(&schema, "p := [lemma=rare] []* [lemma=other].");
        let filter = conjunctive.sentence_filter().unwrap();
        let mut narrowed = index
            .intersect_candidates(filter, |ordinals, _| {
                assert!(ordinals.is_empty());
                true
            })
            .unwrap();
        assert!(!(0..2048).any(|ordinal| narrowed.contains(ordinal).unwrap()));
        assert!(index.intersect_candidates(filter, |_, _| false).is_none());
        assert!(
            selected_index
                .intersect_candidates(filter, |_, _| true)
                .is_none()
        );
        let bound = query(&schema, "p := [lemma=absent].");
        let mut candidates = index
            .candidates(bound.sentence_filter().unwrap())
            .unwrap()
            .unwrap();
        assert!(!(0..2048).any(|ordinal| candidates.contains(ordinal).unwrap()));
        drop(candidates);
        let mut damaged = std::fs::read(root.path().join(NAME)).unwrap();
        damaged[8] ^= 1;
        std::fs::write(root.path().join("damaged"), damaged).unwrap();
        let index = Arc::new(
            PostingIndex::open(
                &root.path().join("damaged"),
                &analysis,
                &schema_id,
                &hash,
                2048,
            )
            .unwrap(),
        );
        let bound = query(&schema, "p := [lemma=common].");
        assert!(
            index
                .candidates(bound.sentence_filter().unwrap())
                .unwrap()
                .is_none()
        );
        assert!(index.verify().is_err());
        let mut damaged = std::fs::read(root.path().join(NAME)).unwrap();
        let at = damaged.len() - 49;
        damaged[at] ^= 1;
        std::fs::write(root.path().join("bad-directory"), damaged).unwrap();
        assert!(
            PostingIndex::open(
                &root.path().join("bad-directory"),
                &analysis,
                &schema_id,
                &hash,
                2048
            )
            .is_err()
        );
        assert!(
            PostingIndex::open(
                &root.path().join(NAME),
                &AnalysisIdentity::from_bytes([5; 32]),
                &schema_id,
                &hash,
                2048
            )
            .is_err()
        );
    }
    #[test]
    fn open_refuses_an_oversized_compressed_chunk_before_query_selection() {
        let root = tempfile::tempdir().unwrap();
        let analysis = AnalysisIdentity::from_bytes([7; 32]);
        let schema = TokenSchemaIdentity::from_bytes([8; 32]);
        let digest = blake3::hash(b"tokens");
        let payload = vec![0; 2 * CHUNK + 1];
        let mut directory = Vec::new();
        directory.extend_from_slice(analysis.as_bytes());
        directory.extend_from_slice(schema.as_bytes());
        directory.extend_from_slice(digest.as_bytes());
        for value in [1, 1, 1] {
            put(&mut directory, value);
        }
        text(&mut directory, "lemma");
        put(&mut directory, 1);
        text(&mut directory, "lemma");
        text(&mut directory, "value");
        for value in [1, 1, 1, 8, payload.len() as u64, 1, 1, 0, 0] {
            put(&mut directory, value);
        }
        directory.extend_from_slice(blake3::hash(&payload).as_bytes());
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&payload);
        bytes.extend_from_slice(&directory);
        bytes.extend_from_slice(&(directory.len() as u64).to_le_bytes());
        bytes.extend_from_slice(blake3::hash(&directory).as_bytes());
        bytes.extend_from_slice(MAGIC);
        let path = root.path().join(NAME);
        std::fs::write(&path, bytes).unwrap();
        assert!(
            matches!(PostingIndex::open(&path, &analysis, &schema, digest.to_hex().as_ref(), 1), Err(CorpusError::InvalidFormat { message, .. }) if message == "chunk range/count")
        );
    }
}
