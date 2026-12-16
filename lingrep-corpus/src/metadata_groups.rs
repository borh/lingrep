//! First-occurrence metadata grouping for ordered sentence and count-table scans.

use lingrep_core::execution::CancellationFlag;
use lingrep_core::spill::{SortedDrain, SortedRunCounts, SpillPolicy, TempBudget};
use serde::{Deserialize, Serialize};
use std::{io, ops::Range, sync::Arc};

use crate::{Admission, DocumentTotals, TooManyValues};

// The first occurrence of a value gives its stable order even if its document
// is excluded from the query. Gaps are harmless. Missing values always sort last.
const MISSING: u64 = u64::MAX;
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
struct Occurrence {
    value: Option<String>,
    position: u64,
    document: u64,
    start: u64,
    end: u64,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
struct Membership {
    first: u64,
    last: u64,
    slot: u64,
}

/// Indexes values in provenance order before applying a query's selection.
/// A value first seen in an excluded or empty document retains its position.
pub struct MetadataIndex {
    occurrences: SortedRunCounts<Occurrence>,
    end: u64,
    position: u64,
    policy: SpillPolicy,
    budget: Arc<TempBudget>,
    cancellation: CancellationFlag,
}

fn overflow() -> io::Error {
    io::Error::other("per-slot count overflow")
}

fn check_cancelled(cancel: &CancellationFlag) -> io::Result<()> {
    if cancel.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "metadata grouping cancelled",
        ));
    }
    Ok(())
}

impl MetadataIndex {
    pub fn new(
        policy: SpillPolicy,
        budget: Arc<TempBudget>,
        cancellation: CancellationFlag,
    ) -> io::Result<Self> {
        let mut occurrences = SortedRunCounts::with_policy(policy, Arc::clone(&budget))?;
        occurrences.set_cancellation(cancellation.clone());
        Ok(Self {
            occurrences,
            position: 0,
            end: 0,
            policy,
            budget,
            cancellation,
        })
    }

    /// Appends one document. Its sentence range must follow all prior ranges.
    pub fn add_document(
        &mut self,
        document: u64,
        range: Range<u64>,
        values: Vec<String>,
    ) -> io::Result<()> {
        check_cancelled(&self.cancellation)?;
        if range.start < self.end {
            return Err(io::Error::other(
                "document sentence ranges are not in corpus order",
            ));
        }
        if !range.is_empty() {
            self.end = range.end;
        }
        let occurrence = |value, position| Occurrence {
            value,
            position,
            document,
            start: range.start,
            end: range.end,
        };
        if values.is_empty() {
            return self.occurrences.add(occurrence(None, 0), 1);
        }
        for value in values {
            let position = self.position;
            self.position = self
                .position
                .checked_add(1)
                .ok_or_else(|| io::Error::other(TooManyValues))?;
            self.occurrences.add(occurrence(Some(value), position), 1)?;
        }
        Ok(())
    }

    pub fn temp_budget(&self) -> Arc<TempBudget> {
        Arc::clone(&self.budget)
    }

    /// Reorders memberships by sentence, resolving every repeated list member
    /// to its first occurrence. Uses the fan-in selected for the scan.
    pub fn into_sentence_tally(self, merge_fan_in: usize) -> io::Result<MetadataTally> {
        self.into_tally(merge_fan_in, |row| {
            (row.start < row.end).then(|| (row.start, row.end - 1))
        })
    }

    pub(crate) fn into_document_tally(self) -> io::Result<MetadataTally> {
        let fan_in = self.policy.merge_fan_in;
        self.into_tally(fan_in, |row| Some((row.document, row.document)))
    }

    fn into_tally(
        self,
        merge_fan_in: usize,
        bounds: impl Fn(&Occurrence) -> Option<(u64, u64)>,
    ) -> io::Result<MetadataTally> {
        let policy = SpillPolicy {
            merge_fan_in,
            ..self.policy
        };
        let mut memberships = SortedRunCounts::with_policy(policy, Arc::clone(&self.budget))?;
        let mut counts = SortedRunCounts::with_policy(policy, self.budget)?;
        memberships.set_cancellation(self.cancellation.clone());
        counts.set_cancellation(self.cancellation.clone());
        let mut occurrences = self.occurrences.into_sorted_drain()?;
        let mut previous = None;
        let mut slot = MISSING;
        let mut distinct = 0u32;
        while let Some((entry, _)) = occurrences.next_entry()? {
            let range = bounds(&entry);
            let Occurrence {
                value, position, ..
            } = entry;
            check_cancelled(&self.cancellation)?;
            if value != previous {
                let label = value.ok_or_else(|| io::Error::other("unordered metadata values"))?;
                distinct = distinct
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other(TooManyValues))?;
                slot = position;
                counts.add((slot, Metric::Label(label.clone())), 1)?;
                previous = Some(label);
            }
            if let Some((first, last)) = range {
                // Multiple occurrences in a list coalesce into one membership.
                memberships.add(Membership { first, last, slot }, 1)?;
            }
        }
        drop(occurrences);
        Ok(MetadataTally {
            memberships: memberships.into_sorted_drain()?,
            pending: None,
            current: None,
            document: None,
            active: Vec::new(),
            counts,
            matched: Vec::new(),
            cancellation: self.cancellation,
        })
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
enum PatternMetric {
    Matches,
    MatchingUnits,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
enum Metric {
    Label(String),
    Document { sentences: u64, tokens: u64 },
    Pattern(u64, PatternMetric),
}

/// Combines weights by pattern within one sentence or document. Each nonzero
/// pattern contributes one matching unit regardless of the number of groups.
pub fn weighted_pattern_counts(
    scratch: &mut Vec<(u64, usize)>,
    matches: impl Iterator<Item = (u64, usize)>,
) -> impl Iterator<Item = io::Result<(u64, usize)>> {
    scratch.clear();
    scratch.extend(matches.filter(|&(_, weight)| weight != 0));
    scratch.sort_unstable_by_key(|&(pattern, _)| pattern);
    scratch
        .chunk_by(|left, right| left.0 == right.0)
        .map(|run| {
            let total = run.iter().try_fold(0usize, |sum, &(_, weight)| {
                sum.checked_add(weight).ok_or_else(overflow)
            })?;
            Ok((run[0].0, total))
        })
}

/// Retains memberships for the current document and a bounded buffer of totals.
pub struct MetadataTally {
    memberships: SortedDrain<Membership>,
    pending: Option<Membership>,
    current: Option<(u64, u64)>,
    document: Option<(u64, u64)>,
    active: Vec<u64>,
    counts: SortedRunCounts<(u64, Metric)>,
    matched: Vec<(u64, usize)>,
    cancellation: CancellationFlag,
}

impl MetadataTally {
    fn flush_document(&mut self) -> io::Result<()> {
        if let Some((sentences, tokens)) = self.document.take() {
            for &slot in &self.active {
                self.counts
                    .add((slot, Metric::Document { sentences, tokens }), 1)?;
            }
        }
        Ok(())
    }

    fn select(&mut self, ordinal: u64) -> io::Result<()> {
        check_cancelled(&self.cancellation)?;
        if self
            .current
            .is_some_and(|(first, last)| (first..=last).contains(&ordinal))
        {
            return Ok(());
        }
        self.flush_document()?;
        self.current = None;
        self.active.clear();
        loop {
            let next = match self.pending.take() {
                Some(next) => next,
                None => match self.memberships.next_entry()? {
                    Some((item, _)) => item,
                    None => break,
                },
            };
            let Membership { first, last, slot } = next;
            if first > ordinal {
                self.pending = Some(next);
                break;
            }
            check_cancelled(&self.cancellation)?;
            if last >= ordinal {
                self.current = Some((first, last));
                self.active.push(slot);
            }
        }
        Ok(())
    }

    /// Adds one admitted sentence in ascending order, with weighted pattern
    /// occurrences. Each pattern contributes at most one matching sentence.
    pub fn observe_sentence(
        &mut self,
        ordinal: u64,
        tokens: usize,
        matches: impl Iterator<Item = (u64, usize)>,
    ) -> io::Result<()> {
        self.select(ordinal)?;
        if self.active.is_empty() {
            return Err(io::Error::other(format!(
                "sentence {ordinal} lies outside every document"
            )));
        }
        let (sentences, total) = self.document.get_or_insert((0, 0));
        *sentences = sentences.checked_add(1).ok_or_else(overflow)?;
        *total = total.checked_add(tokens as u64).ok_or_else(overflow)?;
        self.record_matches(matches)
    }

    pub(crate) fn observe_document(&mut self, doc: DocumentTotals, hits: usize) -> io::Result<()> {
        self.select(doc.document_id)?;
        if self.active.is_empty() {
            self.active.push(MISSING);
        }
        self.document = Some((doc.sentences, doc.tokens));
        self.record_matches(std::iter::once((0, hits)))
    }

    fn record_matches(&mut self, matches: impl Iterator<Item = (u64, usize)>) -> io::Result<()> {
        for group in weighted_pattern_counts(&mut self.matched, matches) {
            let (pattern, occurrences) = group?;
            for &slot in &self.active {
                self.counts.add(
                    (slot, Metric::Pattern(pattern, PatternMetric::Matches)),
                    occurrences,
                )?;
                self.counts.add(
                    (slot, Metric::Pattern(pattern, PatternMetric::MatchingUnits)),
                    1,
                )?;
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<MetadataRows> {
        self.flush_document()?;
        drop(self.memberships);
        let mut counts = self.counts.into_sorted_drain()?;
        let pending = counts.next_entry()?;
        Ok(MetadataRows {
            counts,
            pending,
            cancellation: self.cancellation,
        })
    }
}

pub struct MetadataRows {
    cancellation: CancellationFlag,
    counts: SortedDrain<(u64, Metric)>,
    pending: Option<((u64, Metric), usize)>,
}

pub struct MetadataRow {
    pub value: Option<String>,
    pub admission: Admission,
    pub patterns: Vec<MetadataHits>,
}

pub struct MetadataHits {
    pub ordinal: u64,
    pub matches: u64,
    /// Number of matching sentences for a summary or matching documents for a table entry.
    pub matching_units: u64,
}

impl MetadataRows {
    pub fn next_record(&mut self) -> io::Result<Option<MetadataRow>> {
        while let Some(((slot, _), _)) = &self.pending {
            check_cancelled(&self.cancellation)?;
            let slot = *slot;
            let mut row = MetadataRow {
                value: None,
                admission: Admission {
                    documents_admitted: 0,
                    sentences_admitted: 0,
                    tokens_admitted: 0,
                },
                patterns: Vec::new(),
            };
            while let Some(((current, metric), n)) = self.pending.take() {
                if current != slot {
                    self.pending = Some(((current, metric), n));
                    break;
                }
                let n = n as u64;
                match metric {
                    Metric::Label(value) => row.value = Some(value),
                    Metric::Document { sentences, tokens } => {
                        let totals = &mut row.admission;
                        let add = |total: u64, per_doc: u64| {
                            per_doc
                                .checked_mul(n)
                                .and_then(|v| total.checked_add(v))
                                .ok_or_else(overflow)
                        };
                        totals.documents_admitted = add(totals.documents_admitted, 1)?;
                        totals.sentences_admitted = add(totals.sentences_admitted, sentences)?;
                        totals.tokens_admitted = add(totals.tokens_admitted, tokens)?;
                    }
                    Metric::Pattern(ordinal, PatternMetric::Matches) => {
                        row.patterns.push(MetadataHits {
                            ordinal,
                            matches: n,
                            matching_units: 0,
                        })
                    }
                    Metric::Pattern(ordinal, PatternMetric::MatchingUnits) => {
                        row.patterns
                            .last_mut()
                            .filter(|hits| hits.ordinal == ordinal)
                            .ok_or_else(|| io::Error::other("missing metadata match count"))?
                            .matching_units = n
                    }
                }
                self.pending = self.counts.next_entry()?;
            }
            if row.admission.documents_admitted > 0 {
                return Ok(Some(row));
            }
        }
        Ok(None)
    }
}
