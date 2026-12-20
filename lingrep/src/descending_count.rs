//! A count stored as two words that sort larger counts first.
//!
//! This file compiles as its own crate root with no dependencies, which is
//! the form `proofs/anneal/descending_count` verifies.

/// The first word of `count`: a larger count has a smaller or equal word.
pub(crate) const fn descending_high(count: u64) -> u32 {
    (!count >> 32) as u32
}

/// The second word of `count`, which orders counts with equal first words.
pub(crate) const fn descending_low(count: u64) -> u32 {
    !count as u32
}

/// The count whose words are `high` and `low`.
pub(crate) const fn descending_count(high: u32, low: u32) -> u64 {
    !((high as u64) << 32 | low as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_round_trip_and_reverse_the_order_of_counts() {
        let counts = [
            0,
            1,
            2,
            u32::MAX as u64,
            1 << 32,
            (1 << 32) + 1,
            u64::MAX - 1,
            u64::MAX,
        ];
        let words = |count| [descending_high(count), descending_low(count)];
        for count in counts {
            let [high, low] = words(count);
            assert_eq!(descending_count(high, low), count);
        }
        for pair in counts.windows(2) {
            assert!(words(pair[0]) > words(pair[1]), "{pair:?}");
        }
    }
}
