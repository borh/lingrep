use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;

use serde::Deserialize;

use crate::result_index::{ResultIndex, ResultIndexError};
use crate::snapshot::PatternKey;

pub(crate) const PAGE_SIZE: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OverlapRelation {
    Equal,
    Contains,
    Within,
    Partial,
}

impl OverlapRelation {
    const fn index(self) -> usize {
        match self {
            Self::Equal => 0,
            Self::Contains => 1,
            Self::Within => 2,
            Self::Partial => 3,
        }
    }

    pub(crate) const fn token(self) -> &'static str {
        match self {
            Self::Equal => "equal",
            Self::Contains => "contains",
            Self::Within => "within",
            Self::Partial => "partial",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Equal => "Same span",
            Self::Contains => "Focus contains other",
            Self::Within => "Other contains focus",
            Self::Partial => "Partial overlap",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IndexedSpan {
    pub sequence: u64,
    pub sentence: u64,
    pub span: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OverlapHit {
    pub focus: IndexedSpan,
    pub other: IndexedSpan,
    pub relation: OverlapRelation,
}

#[derive(Debug, Default)]
pub(crate) struct OverlapReport {
    pub counts: [u64; 4],
    pub hits: Vec<OverlapHit>,
    pub next: Option<u64>,
}

struct Occurrences<'a> {
    index: &'a ResultIndex,
    pattern: PatternKey,
    after: i64,
    batch: VecDeque<IndexedSpan>,
    exhausted: bool,
}

impl<'a> Occurrences<'a> {
    fn new(index: &'a ResultIndex, pattern: PatternKey) -> Self {
        Self {
            index,
            pattern,
            after: -1,
            batch: VecDeque::new(),
            exhausted: false,
        }
    }

    async fn next(&mut self) -> Result<Option<IndexedSpan>, ResultIndexError> {
        if self.batch.is_empty() && !self.exhausted {
            let page = self
                .index
                .scan_batch(self.pattern, None, self.after)
                .await?;
            if let Some(last) = page.last() {
                self.after =
                    i64::try_from(last.sequence).map_err(|_| ResultIndexError::InvalidPosition)?;
            } else {
                self.exhausted = true;
            }
            self.batch.extend(page.into_iter().map(|row| IndexedSpan {
                sequence: row.sequence,
                sentence: row.reference.sentence_index,
                span: row.reference.span,
            }));
        }
        Ok(self.batch.pop_front())
    }
}

/// Groups the two occurrence streams by sentence. Each intersecting pair is
/// visited once, when its later-starting span enters the sweep.
pub(crate) async fn compare(
    index: &ResultIndex,
    focus: PatternKey,
    other: PatternKey,
    filter: Option<OverlapRelation>,
    start: u64,
) -> Result<OverlapReport, ResultIndexError> {
    let mut streams = [
        Occurrences::new(index, focus),
        Occurrences::new(index, other),
    ];
    let mut heads = [streams[0].next().await?, streams[1].next().await?];
    let mut report = OverlapReport::default();
    let mut matching = 0_u64;
    let mut visited = 0_usize;
    let mut sentence = Vec::new();
    while let (Some(left), Some(right)) = (&heads[0], &heads[1]) {
        if left.sentence != right.sentence {
            let side = usize::from(right.sentence < left.sentence);
            heads[side] = streams[side].next().await?;
            continue;
        }
        let ordinal = left.sentence;
        sentence.clear();
        for side in 0..2 {
            while heads[side]
                .as_ref()
                .is_some_and(|row| row.sentence == ordinal)
            {
                let row = heads[side].take().expect("checked the head above");
                if !row.span.is_empty() {
                    sentence.push((row, side));
                }
                heads[side] = streams[side].next().await?;
            }
        }
        sentence.sort_unstable_by_key(|(row, _)| (row.span.start, row.sequence));
        let mut active = [BTreeMap::new(), BTreeMap::new()];
        for (row, side) in &sentence {
            for open in &mut active {
                while open.first_key_value().is_some_and(
                    |(&(end, _), _): (&(usize, u64), &&IndexedSpan)| end <= row.span.start,
                ) {
                    open.pop_first();
                }
            }
            for &opposite in active[1 - side].values() {
                let (focus, other) = if *side == 0 {
                    (row, opposite)
                } else {
                    (opposite, row)
                };
                let relation = if focus.span == other.span {
                    OverlapRelation::Equal
                } else if focus.span.start <= other.span.start && other.span.end <= focus.span.end {
                    OverlapRelation::Contains
                } else if other.span.start <= focus.span.start && focus.span.end <= other.span.end {
                    OverlapRelation::Within
                } else {
                    OverlapRelation::Partial
                };
                report.counts[relation.index()] += 1;
                if filter.is_none_or(|selected| selected == relation) {
                    if matching >= start && report.hits.len() < PAGE_SIZE {
                        report.hits.push(OverlapHit {
                            focus: focus.clone(),
                            other: other.clone(),
                            relation,
                        });
                    }
                    matching += 1;
                }
                visited += 1;
                if visited == 4096 {
                    visited = 0;
                    tokio::task::yield_now().await;
                }
            }
            active[*side].insert((row.span.end, row.sequence), row);
        }
    }
    let after = start.saturating_add(PAGE_SIZE as u64);
    report.next = (matching > after).then_some(after);
    Ok(report)
}
