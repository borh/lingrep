//! Counts sentences per pattern, surface and section slot; patterns exceeding the byte limit are withheld in full.

use std::collections::HashMap;

use crate::snapshot::PatternKey;

/// Maximum retained bytes for surface cross-tabulations per workbench.
pub const SURFACE_CEILING_BYTES: usize = 262_144;

/// Why one pattern has no cross-tabulation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SurfaceRefusal {
    /// [`SURFACE_CEILING_BYTES`] was exhausted before this pattern could
    /// allocate a new surface (order-dependent).
    BudgetExhausted,
}

/// One pattern's cross-tabulation, or why it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceSections<'a> {
    Counted {
        /// Surfaces in first-seen order.
        surfaces: &'a [Box<str>],
        /// Row-major `surfaces × slots`.
        counts: &'a [u64],
        /// Distinct sentences matched per surface across the whole corpus.
        ///
        /// Differs from the sum of `counts` across a row because a sentence in
        /// overlapping sections is counted in each active slot but once here.
        totals: &'a [u64],
        slots: usize,
    },
    Refused(&'a SurfaceRefusal),
}

impl SurfaceSections<'_> {
    /// Sentences in which the pattern matched as `surface` within `slot`.
    ///
    /// Returns `None` when the pattern's cross-tabulation was withheld or
    /// `surface` was never observed (distinct from `Some(0)`).
    #[must_use]
    pub fn count(&self, surface: &str, slot: usize) -> Option<u64> {
        let Self::Counted {
            surfaces,
            counts,
            slots,
            ..
        } = self
        else {
            return None;
        };
        let row = surfaces.iter().position(|held| &**held == surface)?;
        counts.get(row * slots + slot).copied()
    }

    /// Yields `(surface, total_sentences)` in first-seen order; empty both for
    /// withheld patterns and patterns with zero matches.
    pub fn variations(&self) -> impl Iterator<Item = (&str, u64)> {
        let (surfaces, totals) = match self {
            Self::Counted {
                surfaces, totals, ..
            } => (*surfaces, *totals),
            Self::Refused(_) => (&[][..], &[][..]),
        };
        surfaces
            .iter()
            .map(|surface| &**surface)
            .zip(totals.iter().copied())
    }
}

/// The retained cross-tabulation: one row per pattern, dense within a row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SurfaceTally {
    slots: usize,
    rows: Box<[SurfaceRow]>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum SurfaceRow {
    Counted {
        surfaces: Box<[Box<str>]>,
        counts: Box<[u64]>,
        totals: Box<[u64]>,
    },
    Refused(SurfaceRefusal),
}

impl SurfaceTally {
    /// Returns a pattern's cross-tabulation; an out-of-catalog pattern returns a budget-withheld result.
    #[must_use]
    pub fn pattern(&self, pattern: PatternKey) -> SurfaceSections<'_> {
        static EXHAUSTED: SurfaceRefusal = SurfaceRefusal::BudgetExhausted;
        match self.rows.get(pattern.index()) {
            Some(SurfaceRow::Counted {
                surfaces,
                counts,
                totals,
            }) => SurfaceSections::Counted {
                surfaces,
                counts,
                totals,
                slots: self.slots,
            },
            Some(SurfaceRow::Refused(refusal)) => SurfaceSections::Refused(refusal),
            None => SurfaceSections::Refused(&EXHAUSTED),
        }
    }
}

#[derive(Debug)]
pub(crate) struct SurfaceTallyBuilder {
    slots: usize,
    rows: Vec<SurfaceRowBuilder>,
    charged: usize,
}

#[derive(Debug)]
enum SurfaceRowBuilder {
    Counted {
        /// Maps each surface to its row index; owned keys allow `&str` lookups
        /// without allocating.
        index: HashMap<Box<str>, usize>,
        order: Vec<Box<str>>,
        counts: Vec<u64>,
        totals: Vec<u64>,
    },
    Refused(SurfaceRefusal),
}

/// Estimated retained bytes for one surface row (counts, total, two owned
/// copies, and ~64 B container overhead).
fn surface_cost(slots: usize, surface: &str) -> usize {
    slots * 8 + 8 + 2 * surface.len() + 64
}

impl SurfaceTallyBuilder {
    pub(crate) fn new(patterns: usize, slots: usize) -> Self {
        Self {
            slots,
            rows: (0..patterns).map(|_| empty_row()).collect(),
            charged: 0,
        }
    }

    pub(crate) fn ensure_patterns(&mut self, patterns: usize) {
        self.rows.resize_with(patterns, empty_row);
    }

    /// Records one sentence match for `(pattern, surface)` in `slot`; callers
    /// must pass distinct `(pattern, surface)` pairs per sentence.
    pub(crate) fn record(&mut self, pattern: PatternKey, surface: &str, slot: usize) {
        let Some(position) = self.position_of(pattern, surface) else {
            return;
        };
        let slots = self.slots;
        let Some(SurfaceRowBuilder::Counted { counts, .. }) = self.rows.get_mut(pattern.index())
        else {
            return;
        };
        if let Some(cell) = counts.get_mut(position * slots + slot) {
            *cell += 1;
        }
    }

    /// Increments the whole-corpus sentence total for `(pattern, surface)`;
    /// call once per sentence before per-slot [`Self::record`] calls.
    pub(crate) fn record_sentence(&mut self, pattern: PatternKey, surface: &str) {
        let Some(position) = self.position_of(pattern, surface) else {
            return;
        };
        let Some(SurfaceRowBuilder::Counted { totals, .. }) = self.rows.get_mut(pattern.index())
        else {
            return;
        };
        if let Some(cell) = totals.get_mut(position) {
            *cell += 1;
        }
    }

    fn position_of(&mut self, pattern: PatternKey, surface: &str) -> Option<usize> {
        let Some(SurfaceRowBuilder::Counted { index, .. }) = self.rows.get(pattern.index()) else {
            return None;
        };
        if let Some(&position) = index.get(surface) {
            return Some(position);
        }
        let slots = self.slots;
        let cost = surface_cost(slots, surface);
        if self.charged + cost > SURFACE_CEILING_BYTES {
            self.refuse(pattern, SurfaceRefusal::BudgetExhausted);
            return None;
        }
        self.charged += cost;
        let SurfaceRowBuilder::Counted {
            index,
            order,
            counts,
            totals,
        } = &mut self.rows[pattern.index()]
        else {
            return None;
        };
        let position = order.len();
        let owned: Box<str> = surface.into();
        index.insert(owned.clone(), position);
        order.push(owned);
        counts.resize((position + 1) * slots, 0);
        totals.resize(position + 1, 0);
        Some(position)
    }

    fn refuse(&mut self, pattern: PatternKey, refusal: SurfaceRefusal) {
        let slots = self.slots;
        let Some(row) = self.rows.get_mut(pattern.index()) else {
            return;
        };
        if let SurfaceRowBuilder::Counted { order, .. } = row {
            let released = order
                .iter()
                .map(|surface| surface_cost(slots, surface))
                .sum::<usize>();
            self.charged = self.charged.saturating_sub(released);
        }
        self.rows[pattern.index()] = SurfaceRowBuilder::Refused(refusal);
    }

    pub(crate) fn finish(self) -> SurfaceTally {
        SurfaceTally {
            slots: self.slots,
            rows: self
                .rows
                .into_iter()
                .map(|row| match row {
                    SurfaceRowBuilder::Counted {
                        order,
                        counts,
                        totals,
                        ..
                    } => SurfaceRow::Counted {
                        surfaces: order.into_boxed_slice(),
                        counts: counts.into_boxed_slice(),
                        totals: totals.into_boxed_slice(),
                    },
                    SurfaceRowBuilder::Refused(refusal) => SurfaceRow::Refused(refusal),
                })
                .collect(),
        }
    }
}

fn empty_row() -> SurfaceRowBuilder {
    SurfaceRowBuilder::Counted {
        index: HashMap::new(),
        order: Vec::new(),
        counts: Vec::new(),
        totals: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(index: usize) -> PatternKey {
        PatternKey::new(index).expect("a pattern key")
    }

    #[test]
    fn a_surface_is_counted_once_per_sentence_and_slot() {
        let mut builder = SurfaceTallyBuilder::new(2, 3);
        builder.record(key(0), "した", 0);
        builder.record(key(0), "した", 0);
        builder.record(key(0), "した", 2);
        builder.record(key(0), "する", 0);
        let tally = builder.finish();
        let row = tally.pattern(key(0));
        assert_eq!(row.count("した", 0), Some(2));
        assert_eq!(row.count("した", 1), Some(0));
        assert_eq!(row.count("した", 2), Some(1));
        assert_eq!(row.count("する", 0), Some(1));
    }

    #[test]
    fn a_pattern_with_no_matches_counts_nothing_and_is_not_withheld() {
        let builder = SurfaceTallyBuilder::new(2, 3);
        let tally = builder.finish();
        assert!(matches!(
            tally.pattern(key(1)),
            SurfaceSections::Counted { surfaces, .. } if surfaces.is_empty()
        ));
    }

    #[test]
    fn withholding_a_pattern_returns_its_bytes_to_the_budget() {
        let mut builder = SurfaceTallyBuilder::new(2, 2);
        for index in 0..100 {
            builder.record(key(0), &format!("s{index}"), 0);
        }
        let held = builder.charged;
        assert!(held > 0, "the first pattern charged the budget");
        builder.record(key(0), &"a".repeat(SURFACE_CEILING_BYTES), 0);
        assert_eq!(
            builder.charged, 0,
            "withholding the row released every byte"
        );
        builder.record(key(1), "あ", 0);
        let tally = builder.finish();
        assert_eq!(
            tally.pattern(key(1)).count("あ", 0),
            Some(1),
            "the second pattern counts on the returned budget"
        );
    }

    #[test]
    fn the_budget_withholds_rows_rather_than_growing_without_bound() {
        let slots = SURFACE_CEILING_BYTES / 8 / 4;
        let mut builder = SurfaceTallyBuilder::new(1, slots);
        for index in 0..8 {
            builder.record(key(0), &format!("s{index}"), 0);
        }
        assert!(builder.charged <= SURFACE_CEILING_BYTES);
        let tally = builder.finish();
        assert_eq!(
            tally.pattern(key(0)),
            SurfaceSections::Refused(&SurfaceRefusal::BudgetExhausted)
        );
    }
}
