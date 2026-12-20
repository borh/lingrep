//! Aggregates exact counts for token-window catalogs.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::sync::Arc;

use compact_str::CompactString;
use lingrep_core::fsm::{ProjectedKeyField, TokenWindow};
use lingrep_core::spill::{SortedDrain, SortedRunCounts, SpillPolicy, TempBudget, TempReservation};
use lingrep_core::test_scale::{ScaleKnob, SpillFileGuard};
use lingrep_core::token_match::{
    AttributeLocator, AttributeValueRef, BoundProjection, TokenSequence,
};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use tempfile::TempPath;

use crate::descending_count::{descending_count, descending_high, descending_low};
use crate::protocol::query::summary::{
    write_key_field_head, write_key_summary_head, write_key_summary_tail,
};
use crate::summary::{
    AggregationGroup, RankedRows, SummaryOrder, SummaryPartition, SummaryRow, SummaryRows,
    VisitError, rank_counts,
};

const MAX_WIDTH: usize = 8;
const ORDER_WORDS: usize = 3 + MAX_WIDTH;
#[cfg(not(test))]
const RUN_RECORDS: usize = 1 << 22;
#[cfg(test)]
const RUN_RECORDS: usize = 8;
const RUN_PREFIX: &str = ".lingrep-window-run";
const JSON_LINES_BYTES: usize = 1 << 18;

const PAD: u32 = 0;
const ABSENT: u32 = 1;
const FIRST_SYMBOL: u32 = 2;
const VALUE_END: u8 = 0xFF;

#[derive(Clone)]
struct Pattern {
    ordinal: u32,
    width: usize,
    names: Vec<CompactString>,
}

struct Runs<const N: usize> {
    buffer: Vec<[u32; N]>,
    runs: Vec<Run>,
    merge_fan_in: usize,
    budget: Arc<TempBudget>,
}

struct Run {
    path: TempPath,
    records: usize,
    _reservation: TempReservation,
}

impl<const N: usize> Runs<N> {
    fn new(budget: &Arc<TempBudget>, merge_fan_in: usize) -> Self {
        Self {
            buffer: Vec::new(),
            runs: Vec::new(),
            merge_fan_in,
            budget: Arc::clone(budget),
        }
    }

    fn push(&mut self, pool: &rayon::ThreadPool, record: [u32; N]) -> io::Result<()> {
        self.buffer.push(record);
        if self.buffer.len() == ScaleKnob::WindowRunRecords.or(RUN_RECORDS) {
            self.spill(pool)?;
        }
        Ok(())
    }

    fn spill(&mut self, pool: &rayon::ThreadPool) -> io::Result<()> {
        pool.install(|| self.buffer.par_sort_unstable());
        let mut records = self.buffer.drain(..);
        let run = write_run(&self.budget, records.len(), || Ok(records.next()))?;
        drop(records);
        self.runs.push(run);
        Ok(())
    }

    fn into_sorted(mut self, pool: &rayon::ThreadPool) -> io::Result<Sorted<N>> {
        pool.install(|| self.buffer.par_sort_unstable());
        while self.runs.len() > self.merge_fan_in {
            let group = (self.runs.len() + 1 - self.merge_fan_in).min(self.merge_fan_in);
            let mut merge = Sorted::<N>::new(Vec::new(), self.runs.drain(..group).collect())?;
            let records = merge.records;
            let run = write_run(&self.budget, records, || merge.next())?;
            drop(merge);
            self.runs.push(run);
        }
        Sorted::new(self.buffer, self.runs)
    }
}

fn write_run<const N: usize>(
    budget: &Arc<TempBudget>,
    records: usize,
    mut next: impl FnMut() -> io::Result<Option<[u32; N]>>,
) -> io::Result<Run> {
    let reservation = budget.reserve((records * N * 4) as u64)?;
    let file = tempfile::Builder::new().prefix(RUN_PREFIX).tempfile()?;
    let _open = SpillFileGuard::open();
    let mut writer = BufWriter::with_capacity(1 << 20, file);
    while let Some(record) = next()? {
        for word in record {
            writer.write_all(&word.to_le_bytes())?;
        }
        #[cfg(feature = "bench-instrumentation")]
        lingrep_core::pipeline_work::add(
            lingrep_core::pipeline_work::Counter::SpillRecordsEncoded,
            1,
        );
    }
    let file = writer
        .into_inner()
        .map_err(io::IntoInnerError::into_error)?;
    Ok(Run {
        path: file.into_temp_path(),
        records,
        _reservation: reservation,
    })
}

enum Source<const N: usize> {
    Memory(std::vec::IntoIter<[u32; N]>),
    File(BufReader<File>, SpillFileGuard),
}

impl<const N: usize> Source<N> {
    fn next(&mut self) -> io::Result<Option<[u32; N]>> {
        match self {
            Self::Memory(records) => Ok(records.next()),
            Self::File(reader, _) => {
                if reader.fill_buf()?.is_empty() {
                    return Ok(None);
                }
                let mut bytes = [0_u8; 4 * ORDER_WORDS];
                let bytes = &mut bytes[..4 * N];
                reader.read_exact(bytes)?;
                #[cfg(feature = "bench-instrumentation")]
                lingrep_core::pipeline_work::add(
                    lingrep_core::pipeline_work::Counter::SpillRecordsDecoded,
                    1,
                );

                let mut record = [0_u32; N];
                for (word, bytes) in record.iter_mut().zip(bytes.as_chunks::<4>().0) {
                    *word = u32::from_le_bytes(*bytes);
                }
                Ok(Some(record))
            }
        }
    }
}

struct Sorted<const N: usize> {
    sources: Vec<Source<N>>,
    heads: BinaryHeap<Reverse<([u32; N], usize)>>,
    records: usize,
    _runs: Vec<Run>,
}

impl<const N: usize> Sorted<N> {
    fn new(memory: Vec<[u32; N]>, runs: Vec<Run>) -> io::Result<Self> {
        let mut records = memory.len();
        let mut sources = vec![Source::Memory(memory.into_iter())];
        for run in &runs {
            records += run.records;
            let file = File::open(&run.path)?;
            sources.push(Source::File(
                BufReader::with_capacity(1 << 18, file),
                SpillFileGuard::open(),
            ));
        }
        let mut heads = BinaryHeap::with_capacity(sources.len());
        for (index, source) in sources.iter_mut().enumerate() {
            if let Some(record) = source.next()? {
                heads.push(Reverse((record, index)));
            }
        }
        Ok(Self {
            sources,
            heads,
            records,
            _runs: runs,
        })
    }

    fn next(&mut self) -> io::Result<Option<[u32; N]>> {
        let Some(Reverse((record, index))) = self.heads.pop() else {
            return Ok(None);
        };
        if let Some(next) = self.sources[index].next()? {
            self.heads.push(Reverse((next, index)));
        }
        Ok(Some(record))
    }
}

struct WindowGroupPlan {
    patterns: Vec<Pattern>,
    attributes: Vec<AttributeLocator>,
}

enum GroupCounter {
    Unigram {
        counts: Vec<u64>,
        absent: u64,
    },
    Windows {
        sentence: Vec<u32>,
        windows: Runs<MAX_WIDTH>,
    },
}

struct WindowGroupTally {
    patterns: Vec<Pattern>,
    attributes: Vec<AttributeLocator>,
    width: usize,
    symbols: FxHashMap<Box<[u8]>, u32>,
    key: Vec<u8>,
    counter: GroupCounter,
}

#[cfg(test)]
const SYMBOL_LIMIT: usize = 8;
#[cfg(not(test))]
const SYMBOL_LIMIT: usize = 65_536;

pub struct WindowTally {
    partial: Option<PartialCounts>,
    groups: Vec<WindowGroupTally>,
    budget: Arc<TempBudget>,
    merge_fan_in: usize,
}

pub struct WindowPlan {
    groups: Vec<WindowGroupPlan>,
}

impl WindowPlan {
    /// `None` unless every definition keys each of its positions, in order,
    /// by one repeated attribute list (definitions with distinct attribute
    /// lists form separate groups).
    pub fn new(
        windows: &[TokenWindow],
        pattern_ordinals: &BTreeMap<String, u64>,
        projection: &BoundProjection,
    ) -> Option<Self> {
        if windows.is_empty() {
            return None;
        }
        let mut groups: Vec<WindowGroupPlan> = Vec::new();
        for window in windows {
            let attributes = window
                .key
                .iter()
                .take_while(|field| field.position == 0)
                .map(|field| field.attribute.clone())
                .collect::<Vec<_>>();
            if attributes.is_empty() {
                return None;
            }
            let positional = window.key.len() == window.width * attributes.len()
                && window.key.iter().enumerate().all(|(index, field)| {
                    field.position == index / attributes.len()
                        && field.attribute == attributes[index % attributes.len()]
                });
            let ordinal = pattern_ordinals
                .get(window.name.as_str())
                .and_then(|ordinal| u32::try_from(*ordinal).ok());
            let (true, Some(ordinal), 1..=MAX_WIDTH) = (positional, ordinal, window.width) else {
                return None;
            };
            let pattern = Pattern {
                ordinal,
                width: window.width,
                names: window.key.iter().map(|field| field.name.clone()).collect(),
            };
            let attributes = attributes
                .into_iter()
                .map(|key| AttributeLocator::for_projection(key, projection))
                .collect::<Vec<_>>();
            if let Some(group) = groups.iter_mut().find(|g| g.attributes == attributes) {
                group.patterns.push(pattern);
            } else {
                groups.push(WindowGroupPlan {
                    patterns: vec![pattern],
                    attributes,
                });
            }
        }
        Some(Self { groups })
    }

    pub fn tally(self, budget: Arc<TempBudget>, merge_fan_in: usize) -> WindowTally {
        let groups = self
            .groups
            .into_iter()
            .map(|group| group.tally(&budget, merge_fan_in))
            .collect();
        WindowTally {
            partial: None,
            groups,
            budget,
            merge_fan_in,
        }
    }
}

impl WindowGroupPlan {
    fn tally(self, budget: &Arc<TempBudget>, merge_fan_in: usize) -> WindowGroupTally {
        let width = self
            .patterns
            .iter()
            .map(|pattern| pattern.width)
            .max()
            .unwrap_or(0);
        let counter = if width == 1 {
            GroupCounter::Unigram {
                counts: Vec::new(),
                absent: 0,
            }
        } else {
            GroupCounter::Windows {
                sentence: Vec::new(),
                windows: Runs::new(budget, merge_fan_in),
            }
        };
        WindowGroupTally {
            patterns: self.patterns,
            attributes: self.attributes,
            width,
            symbols: FxHashMap::default(),
            key: Vec::new(),
            counter,
        }
    }
}

#[inline]
fn intern_token<S: TokenSequence + ?Sized>(
    attributes: &[AttributeLocator],
    symbols: &mut FxHashMap<Box<[u8]>, u32>,
    key: &mut Vec<u8>,
    sentence: &S,
    token: usize,
) -> io::Result<u32> {
    let key_bytes: &[u8] = if attributes.len() == 1 {
        let Some(AttributeValueRef::Scalar(value)) = sentence.value_locator(token, &attributes[0])
        else {
            return Ok(ABSENT);
        };
        value.as_bytes()
    } else {
        key.clear();
        for attribute in attributes {
            match sentence.value_locator(token, attribute) {
                Some(AttributeValueRef::Scalar(value)) => {
                    key.extend_from_slice(value.as_bytes());
                    key.push(VALUE_END);
                }
                None | Some(AttributeValueRef::StringSet(_)) => return Ok(ABSENT),
            }
        }
        key.as_slice()
    };
    if let Some(&symbol) = symbols.get(key_bytes) {
        Ok(symbol)
    } else {
        let symbol = u32::try_from(symbols.len())
            .ok()
            .and_then(|count| count.checked_add(FIRST_SYMBOL))
            .ok_or_else(|| io::Error::other("window symbol count exceeds u32"))?;
        symbols.insert(key_bytes.into(), symbol);
        Ok(symbol)
    }
}

impl WindowGroupTally {
    fn push<S: TokenSequence + ?Sized>(
        &mut self,
        pool: &rayon::ThreadPool,
        sentence: &S,
    ) -> io::Result<usize> {
        match &mut self.counter {
            GroupCounter::Unigram { counts, absent } => {
                for token in 0..sentence.len() {
                    let symbol = intern_token(
                        &self.attributes,
                        &mut self.symbols,
                        &mut self.key,
                        sentence,
                        token,
                    )?;
                    if symbol == ABSENT {
                        *absent += 1;
                    } else {
                        let slot = (symbol - FIRST_SYMBOL) as usize;
                        if slot == counts.len() {
                            counts.push(1);
                        } else {
                            counts[slot] += 1;
                        }
                    }
                }
            }
            GroupCounter::Windows {
                sentence: buf,
                windows,
            } => {
                buf.clear();
                for token in 0..sentence.len() {
                    let symbol = intern_token(
                        &self.attributes,
                        &mut self.symbols,
                        &mut self.key,
                        sentence,
                        token,
                    )?;
                    buf.push(symbol);
                }
                for start in 0..buf.len() {
                    let mut record = [PAD; MAX_WIDTH];
                    for (slot, symbol) in record.iter_mut().zip(&buf[start..]).take(self.width) {
                        *slot = *symbol;
                    }
                    windows.push(pool, record)?;
                }
            }
        }
        Ok(self
            .patterns
            .iter()
            .map(|pattern| (sentence.len() + 1).saturating_sub(pattern.width))
            .sum())
    }

    fn finalize_into(
        self,
        pool: &rayon::ThreadPool,
        top: Option<u64>,
        max_retained: usize,
        total_patterns: usize,
        ordered: &mut Runs<ORDER_WORDS>,
        unkeyed: &mut u64,
    ) -> io::Result<FinalizedGroup> {
        let mut by_value = self.symbols.into_iter().collect::<Vec<_>>();
        pool.install(|| {
            by_value.par_sort_unstable_by(|(left, _), (right, _)| {
                left.split(|byte| *byte == VALUE_END)
                    .cmp(right.split(|byte| *byte == VALUE_END))
            });
        });
        let mut ranks = vec![0_u32; by_value.len() + FIRST_SYMBOL as usize];
        let mut values = Vec::with_capacity(by_value.len() * self.attributes.len());
        for (rank, (key, symbol)) in by_value.into_iter().enumerate() {
            ranks[symbol as usize] = rank as u32;
            for value in key
                .split(|byte| *byte == VALUE_END)
                .take(self.attributes.len())
            {
                values.push(
                    std::str::from_utf8(value)
                        .map_err(|_| io::Error::other("window symbol is not UTF-8"))?
                        .into(),
                );
            }
        }

        let mut top_rows = top
            .and_then(|limit| usize::try_from(limit).ok())
            .filter(|limit| limit.saturating_mul(total_patterns) <= max_retained)
            .map(|limit| {
                let heaps = (0..self.patterns.len())
                    .map(|_| BinaryHeap::new())
                    .collect::<Vec<_>>();
                (limit, heaps)
            });

        self.counter
            .drain_counts(pool, &self.patterns, unkeyed, |index, tokens, count| {
                let mut record = [0_u32; ORDER_WORDS];
                record[0] = self.patterns[index].ordinal;
                record[1] = descending_high(count);
                record[2] = descending_low(count);
                for (slot, symbol) in record[3..].iter_mut().zip(tokens) {
                    *slot = ranks[*symbol as usize];
                }
                if let Some((limit, heaps)) = &mut top_rows {
                    let heap = &mut heaps[index];
                    if heap.len() < *limit {
                        heap.push(record);
                    } else if let Some(mut worst) = heap.peek_mut()
                        && record < *worst
                    {
                        *worst = record;
                    }
                } else {
                    ordered.push(pool, record)?;
                }
                Ok(())
            })?;
        if let Some((_, heaps)) = top_rows {
            for record in heaps.into_iter().flatten() {
                ordered.push(pool, record)?;
            }
        }
        Ok(FinalizedGroup {
            patterns: self.patterns,
            attributes: self.attributes.len(),
            values,
        })
    }
}

impl GroupCounter {
    fn drain_counts(
        self,
        pool: &rayon::ThreadPool,
        patterns: &[Pattern],
        unkeyed: &mut u64,
        mut emit: impl FnMut(usize, &[u32], u64) -> io::Result<()>,
    ) -> io::Result<()> {
        match self {
            GroupCounter::Unigram { counts, absent } => {
                *unkeyed += absent.saturating_mul(patterns.len() as u64);
                for (slot, count) in counts.into_iter().enumerate() {
                    if count == 0 {
                        continue;
                    }
                    let symbol = FIRST_SYMBOL + slot as u32;
                    for index in 0..patterns.len() {
                        emit(index, &[symbol], count)?;
                    }
                }
            }
            GroupCounter::Windows { windows, .. } => {
                let mut windows = windows.into_sorted(pool)?;
                let mut current = [PAD; MAX_WIDTH];
                let mut counts = [0_u64; MAX_WIDTH + 1];
                let mut flush = |window: &[u32; MAX_WIDTH],
                                 counts: &mut [u64; MAX_WIDTH + 1],
                                 from: usize|
                 -> io::Result<()> {
                    for (index, pattern) in patterns.iter().enumerate() {
                        let count = counts[pattern.width];
                        if pattern.width <= from || count == 0 {
                            continue;
                        }
                        let tokens = &window[..pattern.width];
                        if tokens.contains(&ABSENT) {
                            *unkeyed += count;
                            continue;
                        }
                        emit(index, tokens, count)?;
                    }
                    counts[from + 1..].fill(0);
                    Ok(())
                };
                while let Some(window) = windows.next()? {
                    let shared = window
                        .iter()
                        .zip(&current)
                        .take_while(|(left, right)| left == right)
                        .count();
                    if shared < MAX_WIDTH {
                        flush(&current, &mut counts, shared)?;
                        current = window;
                    }
                    for (width, symbol) in window.iter().enumerate() {
                        if *symbol != PAD {
                            counts[width + 1] += 1;
                        }
                    }
                }
                flush(&current, &mut counts, 0)?;
                drop(windows);
            }
        }
        Ok(())
    }
}

// Field names are fixed by the pattern. Only its ordinal and ordered values
// cross a vocabulary boundary. Symbol IDs never escape their source group.
struct PartialCounts {
    counts: SortedRunCounts<(u32, Vec<String>)>,
    policy: SpillPolicy,
    unkeyed: u64,
}

impl PartialCounts {
    fn absorb(&mut self, pool: &rayon::ThreadPool, mut group: WindowGroupTally) -> io::Result<()> {
        if let GroupCounter::Windows { windows, .. } = &mut group.counter {
            windows.merge_fan_in = self.policy.merge_fan_in;
        }
        let mut symbols = vec![Box::<[u8]>::default(); group.symbols.len()];
        for (value, id) in group.symbols {
            symbols[(id - FIRST_SYMBOL) as usize] = value;
        }
        group.counter.drain_counts(
            pool,
            &group.patterns,
            &mut self.unkeyed,
            |index, tokens, count| {
                #[cfg(feature = "bench-instrumentation")]
                lingrep_core::pipeline_work::add(
                    lingrep_core::pipeline_work::Counter::WindowPartialKeys,
                    1,
                );
                let pattern = &group.patterns[index];
                let mut values = Vec::with_capacity(pattern.names.len());
                for token in tokens {
                    let bytes = &symbols[(*token - FIRST_SYMBOL) as usize];
                    for value in bytes
                        .split(|b| *b == VALUE_END)
                        .take(group.attributes.len())
                    {
                        values.push(
                            std::str::from_utf8(value)
                                .map_err(|_| io::Error::other("window symbol is not UTF-8"))?
                                .to_owned(),
                        );
                    }
                }
                self.counts.add(
                    (pattern.ordinal, values),
                    usize::try_from(count)
                        .map_err(|_| io::Error::other("window count exceeds usize"))?,
                )
            },
        )
    }
}

impl WindowTally {
    /// Adds one sentence and returns its window count over every definition.
    pub fn push<S: TokenSequence + ?Sized>(
        &mut self,
        pool: &rayon::ThreadPool,
        sentence: &S,
    ) -> io::Result<usize> {
        let mut total = 0usize;
        for group in &mut self.groups {
            total += group.push(pool, sentence)?;
        }
        if self
            .groups
            .iter()
            .any(|group| group.symbols.len() >= SYMBOL_LIMIT)
        {
            let partial = if let Some(current) = &mut self.partial {
                current
            } else {
                // A partial count run can compact while the local counter reads.
                self.merge_fan_in = (self.merge_fan_in.saturating_sub(1) / 2).max(2);
                let policy = SpillPolicy {
                    // Overlapping windows can repeat long surfaces across many keys.
                    max_pending_bytes: 8 << 20,
                    max_pending_keys: SYMBOL_LIMIT,
                    merge_fan_in: self.merge_fan_in,
                };
                self.partial.insert(PartialCounts {
                    counts: SortedRunCounts::with_policy(policy, Arc::clone(&self.budget))?,
                    policy,
                    unkeyed: 0,
                })
            };
            for group in &mut self.groups {
                if group.symbols.len() < SYMBOL_LIMIT {
                    continue;
                }
                let next = WindowGroupPlan {
                    patterns: group.patterns.clone(),
                    attributes: group.attributes.clone(),
                }
                .tally(&self.budget, self.merge_fan_in);
                partial.absorb(pool, std::mem::replace(group, next))?;
            }
        }
        Ok(total)
    }

    pub fn finalize(
        self,
        pool: &rayon::ThreadPool,
        top: Option<u64>,
    ) -> io::Result<RankedRows<FinalizedWindows>> {
        RankedRows::prepare(top, |limit| self.finish(pool, limit))
    }

    fn finish(
        mut self,
        pool: &rayon::ThreadPool,
        top: Option<u64>,
    ) -> io::Result<FinalizedWindows> {
        let Some(mut partial) = self.partial.take() else {
            return self.finish_local(pool, top);
        };
        let mut names = BTreeMap::new();
        for group in self.groups {
            for pattern in &group.patterns {
                names.insert(u64::from(pattern.ordinal), pattern.names.clone());
            }
            partial.absorb(pool, group)?;
        }
        let ordered = rank_counts(
            partial.counts.into_sorted_drain()?,
            partial.policy,
            Arc::clone(&self.budget),
            top,
            |(ordinal, values)| Ok((SummaryPartition::pattern(u64::from(ordinal)), values)),
        )?;
        Ok(FinalizedWindows {
            rows: WindowRows::Merged {
                ordered: Box::new(ordered),
                names,
            },
            unkeyed: partial.unkeyed,
            budget: self.budget,
        })
    }

    fn finish_local(
        self,
        pool: &rayon::ThreadPool,
        top: Option<u64>,
    ) -> io::Result<FinalizedWindows> {
        let mut ordered = Runs::<ORDER_WORDS>::new(&self.budget, self.merge_fan_in);
        let max_retained = ScaleKnob::WindowRunRecords.or(RUN_RECORDS) / 4;
        let total_patterns = self
            .groups
            .iter()
            .map(|group| group.patterns.len())
            .sum::<usize>();
        let mut unkeyed = 0_u64;
        let mut finalized_groups = Vec::with_capacity(self.groups.len());
        for group in self.groups {
            finalized_groups.push(group.finalize_into(
                pool,
                top,
                max_retained,
                total_patterns,
                &mut ordered,
                &mut unkeyed,
            )?);
        }
        Ok(FinalizedWindows {
            rows: WindowRows::Local {
                groups: finalized_groups,
                ordered: ordered.into_sorted(pool)?,
            },
            unkeyed,
            budget: self.budget,
        })
    }
}

struct FinalizedGroup {
    patterns: Vec<Pattern>,
    attributes: usize,
    values: Vec<Box<str>>,
}

enum WindowRows {
    Local {
        groups: Vec<FinalizedGroup>,
        ordered: Sorted<ORDER_WORDS>,
    },
    Merged {
        ordered: Box<SortedDrain<SummaryOrder<Vec<String>>>>,
        names: BTreeMap<u64, Vec<CompactString>>,
    },
}

pub struct FinalizedWindows {
    rows: WindowRows,
    unkeyed: u64,
    budget: Arc<TempBudget>,
}

impl FinalizedWindows {
    /// Windows left out of the rows because a token lacked a key attribute.
    pub fn records_unkeyed(&self) -> u64 {
        self.unkeyed
    }

    pub fn peak_temp_bytes(&self) -> u64 {
        self.budget.peak_used_bytes()
    }
}

/// The constant parts of one group's summary lines.
struct GroupLines {
    patterns: Vec<PatternLines>,
    /// Each entry of `FinalizedGroup::values` as a JSON string followed by `}`.
    values: Vec<Box<[u8]>>,
}

struct PatternLines {
    head: Vec<u8>,
    field_heads: Vec<Vec<u8>>,
}

impl FinalizedGroup {
    fn lines(&self, pattern_names: &[&str]) -> io::Result<GroupLines> {
        let patterns = self
            .patterns
            .iter()
            .map(|pattern| {
                let name = pattern_names
                    .get(pattern.ordinal as usize)
                    .ok_or_else(|| io::Error::other("unknown window pattern"))?;
                let mut head = Vec::new();
                write_key_summary_head(
                    &mut head,
                    name,
                    SummaryPartition::pattern(u64::from(pattern.ordinal)),
                )?;
                let field_heads = pattern
                    .names
                    .iter()
                    .enumerate()
                    .map(|(index, name)| {
                        let mut field = Vec::new();
                        write_key_field_head(&mut field, index, name)?;
                        Ok(field)
                    })
                    .collect::<io::Result<_>>()?;
                Ok(PatternLines { head, field_heads })
            })
            .collect::<io::Result<_>>()?;
        let values = self
            .values
            .iter()
            .map(|value| {
                let mut json = serde_json::to_vec(&**value)?;
                json.push(b'}');
                Ok(json.into_boxed_slice())
            })
            .collect::<io::Result<_>>()?;
        Ok(GroupLines { patterns, values })
    }
}

/// The position in a locally sorted row stream: the pattern of the last
/// record and that record's rank within the pattern.
#[derive(Default)]
struct LocalCursor {
    current: Option<(usize, usize)>,
    rank: u64,
}

impl LocalCursor {
    /// The next record ranked at most `top` within its pattern, with the
    /// indexes of its group and pattern and its rank.
    fn next(
        &mut self,
        groups: &[FinalizedGroup],
        ordered: &mut Sorted<ORDER_WORDS>,
        top: Option<u64>,
    ) -> io::Result<Option<(usize, usize, u64, [u32; ORDER_WORDS])>> {
        while let Some(record) = ordered.next()? {
            let ordinal = self.current.map(|(gi, pi)| groups[gi].patterns[pi].ordinal);
            if ordinal != Some(record[0]) {
                self.current = groups.iter().enumerate().find_map(|(gi, group)| {
                    group
                        .patterns
                        .iter()
                        .position(|pattern| pattern.ordinal == record[0])
                        .map(|pi| (gi, pi))
                });
                self.rank = 0;
            }
            let (gi, pi) = self
                .current
                .ok_or_else(|| io::Error::other("unknown window pattern"))?;
            self.rank += 1;
            if top.is_none_or(|limit| self.rank <= limit) {
                return Ok(Some((gi, pi, self.rank, record)));
            }
        }
        Ok(None)
    }
}

impl SummaryRows for FinalizedWindows {
    fn visit<E>(
        &mut self,
        top: Option<u64>,
        mut visitor: impl FnMut(SummaryRow) -> Result<(), E>,
    ) -> Result<u64, VisitError<E>> {
        let (groups, ordered) = match &mut self.rows {
            WindowRows::Merged { ordered, names } => {
                let mut previous = None;
                let mut rank = 0;
                let mut emitted = 0;
                while let Some((entry, _)) = ordered.next_entry()? {
                    let ordinal = entry.partition.pattern_ordinal;
                    if previous != Some(ordinal) {
                        previous = Some(ordinal);
                        rank = 0;
                    }
                    rank += 1;
                    if top.is_some_and(|limit| rank > limit) {
                        continue;
                    }
                    let schema = names
                        .get(&ordinal)
                        .ok_or_else(|| io::Error::other("unknown window pattern"))?;
                    if schema.len() != entry.group.len() {
                        return Err(io::Error::other("window key width mismatch").into());
                    }
                    let fields = schema
                        .iter()
                        .cloned()
                        .zip(entry.group)
                        .map(|(name, value)| ProjectedKeyField { name, value })
                        .collect();

                    #[cfg(feature = "bench-instrumentation")]
                    lingrep_core::pipeline_work::add(
                        lingrep_core::pipeline_work::Counter::WindowRowsMaterialized,
                        1,
                    );
                    visitor(SummaryRow {
                        partition: entry.partition,
                        rank,
                        group: AggregationGroup::Key(fields),
                        count: entry.count as u64,
                    })
                    .map_err(VisitError::Visitor)?;
                    emitted += 1;
                }
                return Ok(emitted);
            }
            WindowRows::Local { groups, ordered } => (groups, ordered),
        };
        let mut cursor = LocalCursor::default();
        let mut emitted = 0_u64;
        while let Some((gi, pi, rank, record)) = cursor.next(groups, ordered, top)? {
            let group = &groups[gi];
            let pattern = &group.patterns[pi];
            let mut fields = Vec::with_capacity(pattern.names.len());
            for (symbol, names) in record[3..]
                .iter()
                .zip(pattern.names.chunks(group.attributes))
            {
                let first = *symbol as usize * group.attributes;
                for (name, value) in names.iter().zip(&group.values[first..]) {
                    fields.push(ProjectedKeyField {
                        name: name.clone(),
                        value: String::from(&**value),
                    });
                }
            }

            #[cfg(feature = "bench-instrumentation")]
            lingrep_core::pipeline_work::add(
                lingrep_core::pipeline_work::Counter::WindowRowsMaterialized,
                1,
            );
            visitor(SummaryRow {
                partition: SummaryPartition::pattern(u64::from(pattern.ordinal)),
                rank,
                group: AggregationGroup::Key(fields),
                count: descending_count(record[1], record[2]),
            })
            .map_err(VisitError::Visitor)?;
            emitted += 1;
        }
        Ok(emitted)
    }

    fn visit_json_lines<E>(
        &mut self,
        top: Option<u64>,
        pattern_names: &[&str],
        mut sink: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<Option<u64>, VisitError<E>> {
        let WindowRows::Local { groups, ordered } = &mut self.rows else {
            return Ok(None);
        };
        let encoded = groups
            .iter()
            .map(|group| group.lines(pattern_names))
            .collect::<io::Result<Vec<_>>>()?;
        let mut lines = Vec::with_capacity(2 * JSON_LINES_BYTES);
        let mut cursor = LocalCursor::default();
        let mut emitted = 0_u64;
        while let Some((gi, pi, rank, record)) = cursor.next(groups, ordered, top)? {
            let attributes = groups[gi].attributes;
            let pattern = &encoded[gi].patterns[pi];
            lines.extend_from_slice(&pattern.head);
            for (symbol, heads) in record[3..]
                .iter()
                .zip(pattern.field_heads.chunks(attributes))
            {
                let first = *symbol as usize * attributes;
                for (head, value) in heads.iter().zip(&encoded[gi].values[first..]) {
                    lines.extend_from_slice(head);
                    lines.extend_from_slice(value);
                }
            }
            write_key_summary_tail(
                &mut lines,
                SummaryPartition::pattern(u64::from(groups[gi].patterns[pi].ordinal)),
                descending_count(record[1], record[2]),
                rank,
            )
            .map_err(io::Error::from)?;
            lines.push(b'\n');

            #[cfg(feature = "bench-instrumentation")]
            lingrep_core::pipeline_work::add(
                lingrep_core::pipeline_work::Counter::WindowRowsMaterialized,
                1,
            );
            emitted += 1;
            if lines.len() >= JSON_LINES_BYTES {
                sink(&lines).map_err(VisitError::Visitor)?;
                lines.clear();
            }
        }
        if !lines.is_empty() {
            sink(&lines).map_err(VisitError::Visitor)?;
        }
        Ok(Some(emitted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingrep_core::token_match::AttributeKey;

    #[cfg(target_os = "linux")]
    const FAN_IN: usize = 4;

    fn pool() -> rayon::ThreadPool {
        rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
    }

    fn record(index: usize) -> [u32; 2] {
        [(index * 7919 % 13) as u32, (index * 104_729 % 101) as u32]
    }

    #[cfg(target_os = "linux")]
    fn runs_open() -> usize {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
            .filter(|target| {
                target
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(RUN_PREFIX))
            })
            .count()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn open_run_files_stay_within_fan_in_as_runs_grow() {
        // /proc/self/fd also sees spills from concurrent tests in this process.
        crate::run_isolated_test(module_path!(), "measure_open_run_files");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a private file descriptor table"]
    fn measure_open_run_files() {
        let pool = pool();
        for runs in [3, 17, 70] {
            let mut spill = Runs::<2>::new(&Arc::new(TempBudget::new(u64::MAX)), FAN_IN);
            let mut peak = 0;
            for index in 0..runs * RUN_RECORDS {
                spill.push(&pool, record(index)).unwrap();
                peak = peak.max(runs_open());
            }
            let mut sorted = spill.into_sorted(&pool).unwrap();
            let reading = runs_open();
            while sorted.next().unwrap().is_some() {
                peak = peak.max(runs_open());
            }
            assert!(
                reading > 0,
                "the final merge of {runs} runs reads no run file"
            );
            let peak = peak.max(reading);
            assert!(
                peak <= FAN_IN + 1,
                "{runs} runs held {peak} files open at once, more than fan-in {FAN_IN} plus one"
            );
        }
    }

    #[test]
    fn merging_runs_by_fan_in_yields_the_fully_sorted_records() {
        let pool = pool();
        for (records, fan_in) in [
            (0, 2),
            (5, 2),
            (17, 2),
            (8 * 9 + 3, 2),
            (8 * 70 + 1, 4),
            (8 * 70, 16),
        ] {
            let budget = Arc::new(TempBudget::new(u64::MAX));
            let mut spill = Runs::<2>::new(&budget, fan_in);
            for index in 0..records {
                spill.push(&pool, record(index)).unwrap();
            }
            let mut sorted = spill.into_sorted(&pool).unwrap();
            let mut merged = Vec::new();
            while let Some(record) = sorted.next().unwrap() {
                merged.push(record);
            }
            let mut expected = (0..records).map(record).collect::<Vec<_>>();
            expected.sort_unstable();
            assert_eq!(merged, expected, "{records} records at fan-in {fan_in}");
            drop(sorted);
            assert_eq!(budget.used_bytes(), 0);
        }
    }

    #[test]
    fn long_bigrams_spill_before_the_partial_key_limit() {
        use lingrep_core::fsm::WindowKeyField;
        use lingrep_core::token_match::{
            AttributeKind, BoundTokenSentence, SchemaAttribute, TokenSchema,
        };
        let key = AttributeKey::new("text").unwrap();
        let schema =
            TokenSchema::new([SchemaAttribute::new("text", AttributeKind::Scalar).unwrap()])
                .unwrap();
        let projection = schema.bind_projection([key.clone()]).unwrap();
        let windows = [TokenWindow {
            name: "pair".into(),
            width: 2,
            key: (0..2)
                .map(|position| WindowKeyField {
                    name: format!("w{position}").into(),
                    position,
                    attribute: key.clone(),
                })
                .collect(),
        }];
        let plan =
            WindowPlan::new(&windows, &BTreeMap::from([("pair".into(), 0)]), &projection).unwrap();
        let local_bytes = (SYMBOL_LIMIT * MAX_WIDTH * size_of::<u32>()) as u64;
        let mut tally = plan.tally(Arc::new(TempBudget::new(local_bytes)), 4);
        // Eight symbols start rollover, but the seven pairs fit by count alone.
        let input = BoundTokenSentence::from_projected_values(
            &projection,
            SYMBOL_LIMIT,
            (0..SYMBOL_LIMIT)
                .map(|i| Some(format!("{i}{}", "x".repeat(1 << 20)).into()))
                .collect(),
        )
        .unwrap();
        let error = tally.push(&pool(), &input).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        assert!(tally.partial.is_some());
    }

    #[test]
    fn repeated_window_rollovers_preserve_order_fields_and_unkeyed_counts() {
        use lingrep_core::fsm::WindowKeyField;
        use lingrep_core::token_match::{
            AttributeKind, BoundTokenSentence, SchemaAttribute, TokenSchema,
        };
        let keys = ["text", "upos"].map(|s| AttributeKey::new(s).unwrap());
        let schema = TokenSchema::new(
            ["text", "upos"].map(|name| SchemaAttribute::new(name, AttributeKind::Scalar).unwrap()),
        )
        .unwrap();
        let projection = schema.bind_projection(keys.clone()).unwrap();
        let windows = [1, 2].map(|width| TokenWindow {
            name: format!("w{width}").into(),
            width,
            key: (0..width)
                .flat_map(|position| {
                    keys.iter().map(move |key| WindowKeyField {
                        name: format!("{}-{position}", key.as_str()).into(),
                        position,
                        attribute: key.clone(),
                    })
                })
                .collect(),
        });
        let pool = pool();
        for top in [None, Some(1), Some(3), Some(100)] {
            let plan = WindowPlan::new(
                &windows,
                &BTreeMap::from([("w1".into(), 1), ("w2".into(), 0)]),
                &projection,
            )
            .unwrap();
            let mut tally = plan.tally(Arc::new(TempBudget::new(u64::MAX)), 4);
            let mut expected = BTreeMap::new();
            let mut missing = 0;
            for round in 0..6 {
                let mut sentence = vec![
                    String::new(),
                    "猫".to_owned(),
                    "a".to_owned(),
                    "a\0b".to_owned(),
                    "猫".to_owned(),
                ];
                sentence.extend((0..9).map(|n| format!("{round}-{n}")));
                let fields = sentence
                    .iter()
                    .enumerate()
                    .map(|(i, s)| [Some(s.clone()), (i != 6).then(|| "NOUN".to_owned())])
                    .collect::<Vec<_>>();
                for (ordinal, width) in [(1u64, 1), (0, 2)] {
                    for tokens in fields.windows(width) {
                        if let Some(values) =
                            tokens.iter().flatten().cloned().collect::<Option<Vec<_>>>()
                        {
                            *expected.entry((ordinal, values)).or_insert(0u64) += 1;
                        } else {
                            missing += 1;
                        }
                    }
                }
                let input = BoundTokenSentence::from_projected_values(
                    &projection,
                    fields.len(),
                    fields
                        .into_iter()
                        .flatten()
                        .map(|v| v.map(Into::into))
                        .collect(),
                )
                .unwrap();
                tally.push(&pool, &input).unwrap();
            }
            let mut ordered = expected
                .into_iter()
                .map(|((part, values), count)| (part, Reverse(count), values))
                .collect::<Vec<_>>();
            ordered.sort();
            let mut ranks = [0u64; 2];
            let expected = ordered
                .into_iter()
                .filter_map(|(part, Reverse(count), values)| {
                    let rank = &mut ranks[part as usize];
                    *rank += 1;
                    if top.is_some_and(|n| *rank > n) {
                        return None;
                    }
                    let fields = windows[1 - part as usize]
                        .key
                        .iter()
                        .zip(values)
                        .map(|(k, value)| ProjectedKeyField {
                            name: k.name.clone(),
                            value,
                        })
                        .collect();
                    Some((part, *rank, count, AggregationGroup::Key(fields)))
                })
                .collect::<Vec<_>>();
            let mut rows = tally.finalize(&pool, top).unwrap();
            assert_eq!(rows.source().records_unkeyed(), missing);
            let mut actual = vec![];
            rows.visit(|r| -> io::Result<()> {
                actual.push((r.partition.pattern_ordinal, r.rank, r.count, r.group));
                Ok(())
            })
            .unwrap();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn window_vocabulary_rollover_merges_before_top_and_preserves_absences() {
        use lingrep_core::fsm::WindowKeyField;
        use lingrep_core::token_match::{
            AttributeKind, BoundTokenSentence, SchemaAttribute, TokenSchema,
        };
        let key = AttributeKey::new("text").unwrap();
        let schema =
            TokenSchema::new([SchemaAttribute::new("text", AttributeKind::Scalar).unwrap()])
                .unwrap();
        let projection = schema.bind_projection([key.clone()]).unwrap();
        let windows = [TokenWindow {
            name: "word".into(),
            width: 1,
            key: vec![WindowKeyField {
                name: "word".into(),
                position: 0,
                attribute: key,
            }],
        }];
        let pool = pool();
        let plan =
            WindowPlan::new(&windows, &BTreeMap::from([("word".into(), 0)]), &projection).unwrap();
        let mut tally = plan.tally(Arc::new(TempBudget::new(u64::MAX)), 4);
        for i in 0..32 {
            let mut values = vec![
                Some(format!("a{i}").into()),
                Some(format!("a{i}").into()),
                Some("z".into()),
                None,
            ];
            values.extend((0..6).map(|j| Some(format!("b{i}-{j}").into())));
            let sentence =
                BoundTokenSentence::from_projected_values(&projection, values.len(), values)
                    .unwrap();
            tally.push(&pool, &sentence).unwrap();
            assert!(tally.groups[0].symbols.is_empty());
        }
        let mut finalized = tally.finalize(&pool, Some(1)).unwrap();
        assert_eq!(finalized.source().records_unkeyed(), 32);
        let mut rows = Vec::new();
        finalized
            .visit(|row| -> io::Result<()> {
                rows.push(row);
                Ok(())
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].count, 32);
        assert_eq!(
            rows[0].group,
            AggregationGroup::Key(vec![ProjectedKeyField {
                name: "word".into(),
                value: "z".into()
            }])
        );
    }

    #[test]
    fn multi_group_window_plan_counts_heterogeneous_unigrams_and_absent_values() {
        use lingrep_core::fsm::WindowKeyField;
        use lingrep_core::token_match::{
            AttributeKind, BoundTokenSentence, SchemaAttribute, TokenSchema,
        };

        let upos = AttributeKey::new("upos").unwrap();
        let pos1 = AttributeKey::new("unidic.pos1").unwrap();
        let pos2 = AttributeKey::new("unidic.pos2").unwrap();
        let windows = vec![
            TokenWindow {
                name: "pos_distribution".into(),
                width: 1,
                key: vec![WindowKeyField {
                    name: "upos".into(),
                    position: 0,
                    attribute: upos.clone(),
                }],
            },
            TokenWindow {
                name: "unidic_pos_distribution".into(),
                width: 1,
                key: vec![
                    WindowKeyField {
                        name: "unidic.pos1".into(),
                        position: 0,
                        attribute: pos1.clone(),
                    },
                    WindowKeyField {
                        name: "unidic.pos2".into(),
                        position: 0,
                        attribute: pos2.clone(),
                    },
                ],
            },
        ];
        let ordinals = BTreeMap::from([
            ("pos_distribution".to_string(), 0),
            ("unidic_pos_distribution".to_string(), 1),
        ]);
        let schema = TokenSchema::new([
            SchemaAttribute::new("upos", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("unidic.pos1", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("unidic.pos2", AttributeKind::Scalar).unwrap(),
        ])
        .unwrap();
        let projection = schema.bind_projection([upos, pos1, pos2]).unwrap();
        let plan = WindowPlan::new(&windows, &ordinals, &projection)
            .expect("heterogeneous unigrams form plan");
        assert_eq!(plan.groups.len(), 2);
        let sentence = BoundTokenSentence::from_projected_values(
            &projection,
            3,
            vec![
                Some("NOUN".into()),
                Some("名詞".into()),
                Some("普通名詞".into()),
                Some("VERB".into()),
                Some("動詞".into()),
                None,
                Some("NOUN".into()),
                Some("名詞".into()),
                Some("普通名詞".into()),
            ],
        )
        .unwrap();

        let pool = pool();
        let mut tally = plan.tally(Arc::new(TempBudget::new(u64::MAX)), 4);
        assert_eq!(tally.push(&pool, &sentence).unwrap(), 6);
        let mut finalized = tally.finalize(&pool, None).unwrap();
        assert_eq!(finalized.source().records_unkeyed(), 1);
        let mut rows = Vec::new();
        finalized
            .visit(|row| -> Result<(), std::convert::Infallible> {
                rows.push((row.partition, row.rank, row.group, row.count));
                Ok(())
            })
            .unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].0, SummaryPartition::pattern(0));
        assert_eq!(rows[0].3, 2);
        assert_eq!(rows[1].0, SummaryPartition::pattern(0));
        assert_eq!(rows[1].3, 1);
        assert_eq!(rows[2].0, SummaryPartition::pattern(1));
        assert_eq!(rows[2].3, 2);
    }

    #[test]
    fn directly_encoded_lines_equal_the_lines_serialized_from_visited_rows() {
        use lingrep_core::fsm::WindowKeyField;
        use lingrep_core::token_match::{
            AttributeKind, BoundTokenSentence, SchemaAttribute, TokenSchema,
        };

        let text = AttributeKey::new("text").unwrap();
        let upos = AttributeKey::new("upos").unwrap();
        let key = |width: usize| {
            (0..width)
                .flat_map(|position| {
                    [("text", &text), ("upos", &upos)].map(|(name, attribute)| WindowKeyField {
                        name: format!("$t{}.{name}", position + 1).into(),
                        position,
                        attribute: attribute.clone(),
                    })
                })
                .collect()
        };
        let windows = [("uni\"gram", 1), ("bigram", 2)].map(|(name, width)| TokenWindow {
            name: name.into(),
            width,
            key: key(width),
        });
        let ordinals = BTreeMap::from([("uni\"gram".to_string(), 0), ("bigram".to_string(), 1)]);
        let names = ["uni\"gram", "bigram"];
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("upos", AttributeKind::Scalar).unwrap(),
        ])
        .unwrap();
        let projection = schema.bind_projection([text, upos]).unwrap();
        let tokens = ["猫", "a\"b", "c\\d", "tab\there", "猫", "a\"b", "\u{1}"];
        let sentence = BoundTokenSentence::from_projected_values(
            &projection,
            tokens.len(),
            tokens
                .iter()
                .flat_map(|token| [Some((*token).into()), Some("X".into())])
                .collect(),
        )
        .unwrap();
        let pool = pool();
        let finalize = |top| {
            let mut tally = WindowPlan::new(&windows, &ordinals, &projection)
                .unwrap()
                .tally(Arc::new(TempBudget::new(u64::MAX)), 4);
            tally.push(&pool, &sentence).unwrap();
            tally.finalize(&pool, top).unwrap()
        };

        for top in [None, Some(2)] {
            let mut serialized = Vec::new();
            let visited = finalize(top)
                .visit(|mut row| {
                    let pattern = names[row.partition.pattern_ordinal as usize];
                    crate::protocol::query::summary::write_summary_json(
                        &mut serialized,
                        pattern,
                        &mut row,
                    )?;
                    serialized.push(b'\n');
                    Ok::<_, serde_json::Error>(())
                })
                .unwrap();
            let mut direct = Vec::new();
            let emitted = finalize(top)
                .visit_json_lines(&names, |lines| {
                    direct.extend_from_slice(lines);
                    Ok::<_, std::convert::Infallible>(())
                })
                .unwrap();
            assert_eq!(emitted, Some(visited));
            assert_eq!(
                String::from_utf8(direct).unwrap(),
                String::from_utf8(serialized).unwrap()
            );
            assert_eq!(visited, if top.is_some() { 4 } else { 5 + 5 });
        }
    }
}
