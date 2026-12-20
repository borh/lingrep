use std::collections::{HashMap, HashSet};

use indexmap::IndexSet;
use lingrep_core::test_scale::ScaleKnob;

use crate::snapshot::PatternKey;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct DerivedMatch {
    pub(crate) components: Vec<PatternKey>,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

pub(crate) fn compound_name(names: &[&str], exists: impl Fn(&str) -> bool) -> String {
    let base = format!("複合項目〔{}〕", names.join(" ＋ "));
    if !exists(&base) {
        return base;
    }
    let mut suffix = 2u64;
    loop {
        let candidate = format!("{base}〔{suffix}〕");
        if !exists(&candidate) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

const MAX_SENTENCE_CHAIN_BYTES: usize = 128 * 1024 * 1024;

pub(crate) const MAX_DERIVED_PATTERNS: usize = 16_384;

pub(crate) fn max_derived_patterns() -> usize {
    ScaleKnob::CompoundPatterns.or(MAX_DERIVED_PATTERNS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum CompoundLimitExceeded {
    #[error(
        "One sentence exceeds the compound chain budget. Choose shorter chains under \"Derive compounds\" (複合項目を生成) or search fewer definitions."
    )]
    Sentence,
    #[error(
        "This search exceeds the limit of {0} distinct compounds. Choose shorter chains under \"Derive compounds\" (複合項目を生成) or search fewer definitions."
    )]
    Patterns(usize),
}

fn chain_bytes(components: usize) -> usize {
    // Charge two copies per attempted path, including duplicates.
    2 * (size_of::<DerivedMatch>() + components * size_of::<PatternKey>())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AdjacencyCounts {
    pub(crate) opportunities: u64,
    pub(crate) left: u64,
    pub(crate) right: u64,
    pub(crate) joint: u64,
}

#[derive(Debug, Default)]
pub(crate) struct AdjacencyTally {
    opportunities: u64,
    left: HashMap<PatternKey, u64>,
    right: HashMap<PatternKey, u64>,
    joint: HashMap<[PatternKey; 2], u64>,
}

impl AdjacencyTally {
    pub(crate) fn observe(&mut self, matches: &[(PatternKey, usize, usize)]) {
        let mut ends = HashMap::<usize, HashSet<PatternKey>>::new();
        for &(key, start, end) in matches {
            if start < end {
                ends.entry(end).or_default().insert(key);
            }
        }
        let mut starts = HashMap::<usize, HashSet<PatternKey>>::new();
        for &(key, start, end) in matches {
            if start < end && ends.contains_key(&start) {
                starts.entry(start).or_default().insert(key);
            }
        }
        for (boundary, right) in starts {
            let left = &ends[&boundary];
            self.opportunities += 1;
            for &key in left {
                *self.left.entry(key).or_default() += 1;
            }
            for right_key in right {
                *self.right.entry(right_key).or_default() += 1;
                for &left_key in left {
                    *self.joint.entry([left_key, right_key]).or_default() += 1;
                }
            }
        }
    }

    pub(crate) fn counts(&self, pair: [PatternKey; 2]) -> AdjacencyCounts {
        let [left, right] = pair;
        AdjacencyCounts {
            opportunities: self.opportunities,
            left: self.left.get(&left).copied().unwrap_or_default(),
            right: self.right.get(&right).copied().unwrap_or_default(),
            joint: self.joint.get(&pair).copied().unwrap_or_default(),
        }
    }
}

pub(crate) struct ContiguousChains {
    pub(crate) chains: IndexSet<DerivedMatch>,
    /// Per input match, whether it is a component of any chain.
    pub(crate) in_chain: Vec<bool>,
}

/// Enumerates contiguous paths up to the requested length in one sentence.
/// A derived item is identified by its ordered component keys and full span.
///
/// Fails once the enumeration would hold more than its byte budget.
pub(crate) fn contiguous_chains(
    matches: &[(PatternKey, usize, usize)],
    max_length: usize,
) -> Result<ContiguousChains, CompoundLimitExceeded> {
    let mut output = ContiguousChains {
        chains: IndexSet::new(),
        in_chain: vec![false; matches.len()],
    };
    if matches.windows(2).all(|pair| pair[0].2 < pair[1].1) {
        return Ok(output);
    }
    let mut budget = ScaleKnob::CompoundChainBytes.or(MAX_SENTENCE_CHAIN_BYTES);
    let mut starts = HashMap::<usize, Vec<usize>>::new();
    for (index, &(_, start, _)) in matches.iter().enumerate() {
        starts.entry(start).or_default().push(index);
    }
    let mut path = Vec::new();
    let result = matches
        .iter()
        .enumerate()
        .try_for_each(|(index, &(key, start, end))| {
            path.clear();
            path.push((index, key));
            extend(
                matches,
                &starts,
                start..end,
                max_length,
                &mut path,
                &mut budget,
                &mut output,
            )
        });
    #[cfg(any(test, feature = "testing"))]
    held_chains::record(output.chains.len());
    result?;
    Ok(output)
}

/// The most distinct chains `contiguous_chains` has held for one sentence.
#[cfg(any(test, feature = "testing"))]
pub mod held_chains {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static PEAK: AtomicUsize = AtomicUsize::new(0);

    pub(super) fn record(chains: usize) {
        PEAK.fetch_max(chains, Ordering::Relaxed);
    }

    /// Returns the peak since the last call and resets it.
    pub fn take_peak() -> usize {
        PEAK.swap(0, Ordering::Relaxed)
    }
}

fn extend(
    matches: &[(PatternKey, usize, usize)],
    starts: &HashMap<usize, Vec<usize>>,
    span: std::ops::Range<usize>,
    max_length: usize,
    path: &mut Vec<(usize, PatternKey)>,
    budget: &mut usize,
    output: &mut ContiguousChains,
) -> Result<(), CompoundLimitExceeded> {
    let std::ops::Range { start, end } = span;
    // Every adjacent pair is visited as a two-match path, including pairs
    // whose component keys and span collapse to the same displayed compound.
    if let [(left, _), (right, _)] = path.as_slice() {
        output.in_chain[*left] = true;
        let (_, left_start, left_end) = matches[*left];
        if left_start < left_end {
            output.in_chain[*right] = true;
        }
    }
    if path.len() >= 2 {
        *budget = budget
            .checked_sub(chain_bytes(path.len()))
            .ok_or(CompoundLimitExceeded::Sentence)?;
        output.chains.insert(DerivedMatch {
            components: path.iter().map(|(_, key)| *key).collect(),
            start,
            end,
        });
    }
    if path.len() >= max_length {
        return Ok(());
    }
    for &index in starts.get(&end).into_iter().flatten() {
        let (key, _, next_end) = matches[index];
        if next_end <= end {
            continue;
        }
        path.push((index, key));
        extend(
            matches,
            starts,
            start..next_end,
            max_length,
            path,
            budget,
            output,
        )?;
        path.pop();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(index: usize) -> PatternKey {
        PatternKey::new(index).unwrap()
    }

    #[test]
    fn bounded_chains_cover_every_start_even_when_every_token_has_two_labels() {
        let matches = (0..30)
            .flat_map(|i| [(key(0), i, i + 1), (key(1), i, i + 1)])
            .collect::<Vec<_>>();
        for (length, expected) in [(2, 29 * 4), (3, 29 * 4 + 28 * 8)] {
            let result = contiguous_chains(&matches, length).unwrap();
            assert_eq!(result.chains.len(), expected);
            assert!(result.in_chain.iter().all(|&included| included));
            for chain in result.chains {
                assert_eq!(chain.end - chain.start, chain.components.len());
                assert!((2..=length).contains(&chain.components.len()));
            }
        }
    }

    #[test]
    fn paths_with_the_same_compound_identity_mark_every_component() {
        let chains = contiguous_chains(
            &[
                (key(0), 0, 1),
                (key(0), 0, 2),
                (key(1), 1, 3),
                (key(1), 2, 3),
            ],
            usize::MAX,
        )
        .unwrap();
        assert_eq!(chains.chains.len(), 1);
        assert_eq!(chains.in_chain, [true, true, true, true]);
    }

    #[test]
    fn enumerates_every_contiguous_chain_without_crossing_gaps() {
        let derived = contiguous_chains(
            &[
                (key(0), 0, 2),
                (key(1), 2, 3),
                (key(2), 3, 5),
                (key(3), 6, 7),
            ],
            usize::MAX,
        )
        .unwrap();
        assert_eq!(
            derived.in_chain,
            [true, true, true, false],
            "the match past the gap is in no chain"
        );
        let sequences = derived
            .chains
            .iter()
            .map(|chain| {
                (
                    chain
                        .components
                        .iter()
                        .map(|key| key.index())
                        .collect::<Vec<_>>(),
                    chain.start,
                    chain.end,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            sequences,
            [
                (vec![0, 1], 0, 3),
                (vec![0, 1, 2], 0, 5),
                (vec![1, 2], 2, 5),
            ]
        );
    }

    #[test]
    #[ignore = "release benchmark for compound enumeration"]
    fn measure_compound_enumeration() {
        let matches = (0..12)
            .flat_map(|i| [(key(0), i, i + 1), (key(1), i, i + 1)])
            .collect::<Vec<_>>();
        for _ in 0..64 {
            let derived = contiguous_chains(std::hint::black_box(&matches), usize::MAX).unwrap();
            assert_eq!(derived.chains.len(), 16_332);
        }
    }

    #[test]
    fn overlapping_alternatives_produce_distinct_component_sequences() {
        let chains = contiguous_chains(
            &[(key(0), 0, 1), (key(1), 0, 1), (key(2), 1, 2)],
            usize::MAX,
        )
        .unwrap()
        .chains;
        assert_eq!(chains.len(), 2);
        assert!(chains.iter().any(|chain| {
            chain.components == [key(0), key(2)] && chain.start == 0 && chain.end == 2
        }));
        assert!(chains.iter().any(|chain| {
            chain.components == [key(1), key(2)] && chain.start == 0 && chain.end == 2
        }));
    }
}
