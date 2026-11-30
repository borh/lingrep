//! Ordinal selection and batch packing for a prepared sentence source.

use lingrep_core::execution::{CorpusSample, SentenceAdmission, SentenceLocation};
use roaring::RoaringTreemap;

use crate::CorpusError;

/// A lookup failure and the corpus sentence ordinal it was made for.
pub(crate) type OrdinalError = (u64, CorpusError);

/// Cursor over the corpus sentence ordinals a source visits: a half-open
/// range, optionally restricted to ascending listed ordinals and to the
/// token blocks a sample admits.
#[derive(Debug)]
pub(crate) struct OrdinalWalk {
    next: u64,
    end: u64,
    listed: Option<(Vec<u64>, usize)>,
    sample: Option<CorpusSample>,
}

impl OrdinalWalk {
    pub(crate) fn new(sentence_count: u64) -> Self {
        Self {
            next: 0,
            end: sentence_count,
            listed: None,
            sample: None,
        }
    }

    pub(crate) fn with_range(mut self, range: std::ops::Range<u64>, sentence_count: u64) -> Self {
        self.end = range.end.min(sentence_count);
        self.next = range.start.min(self.end);
        self
    }

    /// `ordinals` must ascend.
    pub(crate) fn with_listed(mut self, ordinals: Vec<u64>) -> Self {
        self.listed = Some((ordinals, 0));
        self
    }

    pub(crate) fn with_sample(mut self, sample: Option<CorpusSample>) -> Self {
        self.sample = sample;
        self
    }

    pub(crate) fn position(&self) -> u64 {
        self.next
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.next >= self.end
    }

    /// Moves the cursor back to an ordinal it already returned, so the next
    /// call returns it again.
    pub(crate) fn rewind(&mut self, ordinal: u64) {
        self.next = ordinal;
    }

    /// Returns the next ordinal in the range that the listing and the block
    /// sample admit, and moves the cursor past it.
    ///
    /// `block_of` returns the first sentence ordinal and the sentence count
    /// of the token block that contains the ordinal. The cursor calls
    /// `block_of` only when sampling by block.
    pub(crate) fn next_sampled(
        &mut self,
        mut block_of: impl FnMut(u64) -> Result<(u64, u64), CorpusError>,
    ) -> Result<Option<u64>, OrdinalError> {
        while self.next < self.end {
            if let Some((listed, at)) = &mut self.listed {
                while listed.get(*at).is_some_and(|next| *next < self.next) {
                    *at += 1;
                }
                match listed.get(*at) {
                    Some(next) if *next < self.end => self.next = *next,
                    _ => {
                        self.next = self.end;
                        return Ok(None);
                    }
                }
            }
            let ordinal = self.next;
            if let Some(sample) = self.sample {
                let (first, count) = block_of(ordinal).map_err(|error| (ordinal, error))?;
                if !sample.admits(first) {
                    self.next = first + count;
                    continue;
                }
            }
            self.next += 1;
            return Ok(Some(ordinal));
        }
        Ok(None)
    }
}

/// Whether a sentence survives the exclusion set and the admission.
///
/// `location` is called only when the admission is restricted and the
/// ordinal is not excluded.
pub(crate) fn admits(
    ordinal: u64,
    excluded: Option<&RoaringTreemap>,
    admission: &SentenceAdmission,
    location: impl FnOnce(u64) -> Result<SentenceLocation, CorpusError>,
) -> Result<bool, CorpusError> {
    if excluded.is_some_and(|set| set.contains(ordinal)) {
        return Ok(false);
    }
    if admission.is_unrestricted() {
        return Ok(true);
    }
    Ok(admission.admits(&location(ordinal)?))
}

/// Ordinals packed into one batch, and the first selected ordinal that did
/// not fit.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Packed {
    pub(crate) ordinals: Vec<u64>,
    pub(crate) deferred: Option<u64>,
}

/// Takes selected ordinals while the batch holds fewer than `max_sentences`
/// and their resident sizes sum to at most `max_bytes`. The first ordinal is
/// taken whatever its size, so every batch makes progress.
pub(crate) fn pack(
    selected: impl Iterator<Item = Result<u64, OrdinalError>>,
    mut resident: impl FnMut(u64) -> Result<usize, CorpusError>,
    max_sentences: usize,
    max_bytes: usize,
) -> Result<Packed, OrdinalError> {
    let mut ordinals = Vec::new();
    let mut bytes = 0_usize;
    let mut selected = selected;
    while ordinals.len() < max_sentences {
        let Some(ordinal) = selected.next().transpose()? else {
            break;
        };
        let size = resident(ordinal).map_err(|error| (ordinal, error))?;
        if !ordinals.is_empty()
            && bytes
                .checked_add(size)
                .is_none_or(|total| total > max_bytes)
        {
            return Ok(Packed {
                ordinals,
                deferred: Some(ordinal),
            });
        }
        bytes += size;
        ordinals.push(ordinal);
    }
    Ok(Packed {
        ordinals,
        deferred: None,
    })
}

/// Keeps ordinals that the postings may contain or whose resident size
/// exceeds `max_bytes`. Appends the remaining ordinals to `absent`.
pub(crate) fn retain_candidates(
    ordinals: Vec<u64>,
    mut resident: impl FnMut(u64) -> Result<usize, CorpusError>,
    mut contains: impl FnMut(u64) -> Result<bool, CorpusError>,
    max_bytes: usize,
    absent: &mut Vec<u64>,
) -> Result<Vec<u64>, OrdinalError> {
    let mut retained = Vec::with_capacity(ordinals.len());
    for ordinal in ordinals {
        let size = resident(ordinal).map_err(|error| (ordinal, error))?;
        if size > max_bytes || contains(ordinal).map_err(|error| (ordinal, error))? {
            retained.push(ordinal);
        } else {
            absent.push(ordinal);
        }
    }
    Ok(retained)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks_of(size: u64) -> impl FnMut(u64) -> Result<(u64, u64), CorpusError> {
        move |ordinal| Ok((ordinal / size * size, size))
    }

    fn drain(walk: &mut OrdinalWalk, block_size: u64) -> Vec<u64> {
        std::iter::from_fn(|| walk.next_sampled(blocks_of(block_size)).unwrap()).collect()
    }

    fn ok(ordinals: &[u64]) -> impl Iterator<Item = Result<u64, OrdinalError>> + '_ {
        ordinals.iter().copied().map(Ok)
    }

    #[test]
    fn a_range_walk_visits_each_ordinal_once() {
        let mut walk = OrdinalWalk::new(10).with_range(3..7, 10);
        assert_eq!(drain(&mut walk, 4), [3, 4, 5, 6]);
        assert!(walk.is_finished());
        let mut clamped = OrdinalWalk::new(10).with_range(8..20, 10);
        assert_eq!(drain(&mut clamped, 4), [8, 9]);
        let mut empty = OrdinalWalk::new(10).with_range(12..20, 10);
        assert_eq!(drain(&mut empty, 4), Vec::<u64>::new());
        assert_eq!(empty.position(), 10);
    }

    #[test]
    fn listed_ordinals_are_limited_to_the_range_and_skip_passed_entries() {
        let mut walk = OrdinalWalk::new(20)
            .with_range(2..15, 20)
            .with_listed(vec![0, 2, 2, 9, 14, 15, 18]);
        assert_eq!(drain(&mut walk, 4), [2, 9, 14]);
        assert_eq!(walk.position(), 15);
    }

    #[test]
    fn a_rewound_listed_ordinal_is_returned_again() {
        let mut walk = OrdinalWalk::new(20).with_listed(vec![3, 7, 11]);
        assert_eq!(walk.next_sampled(blocks_of(4)).unwrap(), Some(3));
        assert_eq!(walk.next_sampled(blocks_of(4)).unwrap(), Some(7));
        walk.rewind(7);
        assert_eq!(drain(&mut walk, 4), [7, 11]);
    }

    #[test]
    fn a_block_sample_skips_whole_unsampled_blocks() {
        let sample = CorpusSample::new(500_000, 7).unwrap();
        let expected = (0..40_u64)
            .filter(|ordinal| sample.admits(ordinal / 8 * 8))
            .collect::<Vec<_>>();
        let mut lookups = 0;
        let mut walk = OrdinalWalk::new(40).with_sample(Some(sample));
        let visited = std::iter::from_fn(|| {
            walk.next_sampled(|ordinal| {
                lookups += 1;
                blocks_of(8)(ordinal)
            })
            .unwrap()
        })
        .collect::<Vec<_>>();
        assert_eq!(visited, expected);
        let skipped_blocks = (0..5_u64).filter(|block| !sample.admits(block * 8)).count();
        assert_eq!(lookups, expected.len() + skipped_blocks);
    }

    #[test]
    fn a_block_lookup_failure_names_its_ordinal() {
        let mut walk = OrdinalWalk::new(10)
            .with_range(4..10, 10)
            .with_sample(CorpusSample::new(1, 0));
        let error = walk
            .next_sampled(|_| Err(CorpusError::UnsortedOrdinals))
            .unwrap_err();
        assert_eq!(error.0, 4);
    }

    #[test]
    fn exclusion_precedes_admission_and_skips_the_location_lookup() {
        let excluded = [2_u64].into_iter().collect::<RoaringTreemap>();
        let restricted = SentenceAdmission::Sentences([1_u64].into_iter().collect());
        let unused = |_| -> Result<SentenceLocation, CorpusError> { panic!("location read") };
        assert!(!admits(2, Some(&excluded), &restricted, unused).unwrap());
        assert!(admits(2, None, &SentenceAdmission::All, unused).unwrap());
        assert!(admits(3, Some(&excluded), &SentenceAdmission::All, unused).unwrap());
    }

    #[test]
    fn packing_stops_at_the_sentence_and_byte_limits() {
        let size = |ordinal: u64| Ok(10 + ordinal as usize);
        assert_eq!(
            pack(ok(&[0, 1, 2, 3, 4]), size, 3, 1_000).unwrap(),
            Packed {
                ordinals: vec![0, 1, 2],
                deferred: None,
            }
        );
        assert_eq!(
            pack(ok(&[0, 1, 2, 3]), size, 10, 21).unwrap(),
            Packed {
                ordinals: vec![0, 1],
                deferred: Some(2),
            }
        );
        assert_eq!(
            pack(ok(&[50, 0]), size, 10, 5).unwrap(),
            Packed {
                ordinals: vec![50],
                deferred: Some(0),
            }
        );
        assert_eq!(
            pack(ok(&[]), size, 10, 5).unwrap(),
            Packed {
                ordinals: vec![],
                deferred: None,
            }
        );
    }

    #[test]
    fn packing_reports_the_ordinal_of_a_failed_size_lookup() {
        let error = pack(
            ok(&[4, 5]),
            |ordinal| {
                if ordinal == 5 {
                    Err(CorpusError::UnsortedOrdinals)
                } else {
                    Ok(1)
                }
            },
            10,
            100,
        )
        .unwrap_err();
        assert_eq!(error.0, 5);
    }

    #[test]
    fn candidates_keep_matches_and_oversized_sentences() {
        let mut absent = Vec::new();
        let retained = retain_candidates(
            vec![1, 2, 3, 4, 5, 6],
            |ordinal| Ok(if ordinal == 4 { 500 } else { 10 }),
            |ordinal| Ok(ordinal % 3 == 0),
            100,
            &mut absent,
        )
        .unwrap();
        assert_eq!(retained, [3, 4, 6]);
        assert_eq!(absent, [1, 2, 5]);
    }

    #[test]
    fn a_failed_candidate_lookup_keeps_the_absent_ordinals_found_before_it() {
        let mut absent = Vec::new();
        let error = retain_candidates(
            vec![1, 2, 3],
            |_| Ok(1),
            |ordinal| {
                if ordinal == 3 {
                    Err(CorpusError::UnsortedOrdinals)
                } else {
                    Ok(false)
                }
            },
            100,
            &mut absent,
        )
        .unwrap_err();
        assert_eq!(error.0, 3);
        assert_eq!(absent, [1, 2]);
    }
}
