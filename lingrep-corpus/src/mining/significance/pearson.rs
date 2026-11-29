use spec_math::cephes64::{igam, igamc};

use super::{Moments, critical};

const CUTS_PER_UNIT: usize = 50;
const LAST_CUT: usize = 30 * CUTS_PER_UNIT;
const CUT_COUNT: usize = LAST_CUT + 1;

pub(super) fn tail(moment: Moments, count: u32) -> f64 {
    let offset = f64::from(count) - 0.5 - moment.mean;
    if moment.variance <= 0.0 || offset <= 0.0 {
        return 1.0;
    }
    let sd = moment.variance.sqrt();
    let skew = moment.third / (moment.variance * sd);
    if skew.abs() < 0.002 {
        return 0.5 * libm::erfc(offset / (sd * std::f64::consts::SQRT_2));
    }
    let shape = 4.0 / (skew * skew);
    let scale = sd * skew.abs() / 2.0;
    if skew.is_sign_positive() {
        igamc(shape, (shape + offset / scale).max(0.0))
    } else {
        igam(shape, (shape - offset / scale).max(0.0))
    }
}

pub(super) fn score(probability: f64) -> f64 {
    -probability.max(1e-300).log10()
}

fn cut(index: usize) -> f64 {
    index as f64 / CUTS_PER_UNIT as f64
}

fn bucket(best: f64) -> usize {
    let index = ((best * CUTS_PER_UNIT as f64) as usize).min(LAST_CUT);
    if cut(index) > best { index - 1 } else { index }
}

pub(super) fn cut_index(value: f64) -> Option<usize> {
    (0.0..=cut(LAST_CUT))
        .contains(&value)
        .then(|| bucket(value))
        .filter(|&index| cut(index) == value)
}

#[derive(Clone)]
pub(super) struct Maxima {
    maxima: Vec<f32>,
    hypotheses: Vec<u64>,
    fixed_cut: Option<usize>,
}

impl Maxima {
    pub(super) fn new(labels: usize, permutations: usize, fixed_cut: Option<usize>) -> Self {
        let width = if fixed_cut.is_some() { 1 } else { CUT_COUNT };
        Self {
            maxima: vec![0.0; permutations * width],
            hypotheses: vec![0; labels * width],
            fixed_cut,
        }
    }

    pub(super) fn has_fixed_cut(&self) -> bool {
        self.fixed_cut.is_some()
    }

    fn width(&self) -> usize {
        if self.fixed_cut.is_some() {
            1
        } else {
            CUT_COUNT
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.maxima.len() * size_of::<f32>() + self.hypotheses.len() * size_of::<u64>()
    }

    pub(super) fn record_bound(&mut self, label: usize, best: f64) -> Option<usize> {
        let index = bucket(best);
        let column = match self.fixed_cut {
            Some(cut) if index < cut => return None,
            Some(_) => 0,
            None => index,
        };
        let offset = label * self.width() + column;
        self.hypotheses[offset] += 1;
        Some(column)
    }

    pub(super) fn permutation(&mut self, index: usize) -> &mut [f32] {
        let width = self.width();
        &mut self.maxima[index * width..][..width]
    }

    pub(super) fn merge(&mut self, other: Self) {
        for (value, other) in self.maxima.iter_mut().zip(other.maxima) {
            *value = value.max(other);
        }
        for (count, other) in self.hypotheses.iter_mut().zip(other.hypotheses) {
            *count += other;
        }
    }

    pub(super) fn calibrated(mut self, alpha: f64) -> (f64, Vec<u64>, Vec<f64>) {
        if let Some(selected) = self.fixed_cut {
            return (
                cut(selected),
                self.hypotheses,
                self.maxima.into_iter().map(f64::from).collect(),
            );
        }
        for values in self.maxima.as_chunks_mut::<CUT_COUNT>().0 {
            for index in (0..LAST_CUT).rev() {
                values[index] = values[index].max(values[index + 1]);
            }
        }
        let maxima_at = |index: usize| {
            self.maxima
                .as_chunks::<CUT_COUNT>()
                .0
                .iter()
                .map(|row| f64::from(row[index]))
                .collect::<Vec<_>>()
        };
        let (mut first, mut last) = (0, LAST_CUT);
        while first < last {
            let mid = usize::midpoint(first, last);
            if critical(maxima_at(mid), alpha).is_some_and(|value| value <= cut(mid)) {
                last = mid;
            } else {
                first = mid + 1;
            }
        }
        let counts = self
            .hypotheses
            .as_chunks::<CUT_COUNT>()
            .0
            .iter()
            .map(|label| label[first..].iter().sum())
            .collect();
        (cut(first), counts, maxima_at(first))
    }

    pub(super) fn clear_hypotheses(&mut self) {
        self.hypotheses.fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_prunes_by_the_attainable_score_across_labels() {
        let mut maxima = Maxima::new(2, 3, None);
        let strong = maxima.record_bound(0, 3.2).unwrap();
        let weak = maxima.record_bound(1, 1.25).unwrap();
        for (index, (high_bound, low_bound)) in [(0.9, 1.25), (0.8, 1.0), (0.7, 0.6)]
            .into_iter()
            .enumerate()
        {
            let row = maxima.permutation(index);
            row[strong] = high_bound;
            row[weak] = low_bound;
        }
        let (cut, counts, surviving_maxima) = maxima.calibrated(0.25);
        assert_eq!(cut, 1.26);
        assert_eq!(counts, [1, 0]);
        assert_eq!(surviving_maxima, [0.9_f32, 0.8, 0.7].map(f64::from));
    }

    #[test]
    fn fixed_grid_cuts_use_unrounded_bounds_and_rounded_maxima() {
        let value = 0.400_000_01_f64 as f32;
        for threshold in [0.0_f64, 6.90, 30.0] {
            let mut maxima = Maxima::new(2, 2, cut_index(threshold));
            assert_eq!(maxima.bytes(), 2 * size_of::<f32>() + 2 * size_of::<u64>());
            let previous = if threshold == 0.0 {
                0.0
            } else {
                f64::from_bits(threshold.to_bits() - 1)
            };
            assert_eq!(
                maxima.record_bound(0, previous),
                (threshold == 0.0).then_some(0)
            );
            let first = maxima.record_bound(1, threshold).unwrap();
            let second = maxima.record_bound(1, threshold + 0.001).unwrap();
            maxima.permutation(0)[first] = value;
            maxima.permutation(1)[second] = value;
            assert_eq!(
                maxima.calibrated(0.25),
                (
                    threshold,
                    vec![u64::from(threshold == 0.0), 2],
                    vec![f64::from(value); 2],
                )
            );
        }
    }

    #[test]
    fn pearson_scores_match_the_stage_b_reference_for_both_skew_directions() {
        for (labels, observed, expected) in [
            ([11, 13, 19], 24, 1.835_946_313_299_059_7),
            ([60, 79, 22], 50, 4.390_002_223_799_645),
        ] {
            let mut moment = Moments::default();
            for ((units, support), labels) in [71, 92, 41].into_iter().zip([7, 22, 31]).zip(labels)
            {
                moment.add(units, support, labels, true);
            }
            let actual = score(tail(moment, observed));
            assert!(
                (actual - expected).abs() <= 1e-9,
                "{actual:.16} != {expected:.16}"
            );
        }
    }
}
