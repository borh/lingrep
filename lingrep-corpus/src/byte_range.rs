//! Bounds arithmetic for reading a range of a prepared component's bytes.
//!
//! This file compiles as its own crate root with no dependencies, which is
//! the form `proofs/anneal/byte_range` verifies.

/// Why `offset..offset + len` is not a range of the available bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RangeError {
    /// `offset + len` exceeds `u64::MAX`.
    Overflow,
    /// The range ends after the last available byte.
    OutOfBounds,
}

/// Whether `offset + len`, computed without wrapping, is at most `available`.
pub(crate) const fn range_fits(available: u64, offset: u64, len: u64) -> bool {
    offset as u128 + len as u128 <= available as u128
}

/// Checks that the `len` bytes at `offset` lie within `available` bytes.
pub(crate) const fn check_range(available: u64, offset: u64, len: u64) -> Result<(), RangeError> {
    if range_fits(available, offset, len) {
        Ok(())
    } else if range_fits(u64::MAX, offset, len) {
        Err(RangeError::OutOfBounds)
    } else {
        Err(RangeError::Overflow)
    }
}

/// The `len` bytes of `bytes` at `offset`.
pub(crate) fn subslice(bytes: &[u8], offset: u64, len: u64) -> Result<&[u8], RangeError> {
    check_range(bytes.len() as u64, offset, len)?;
    bytes
        .get(offset as usize..)
        .and_then(|tail| tail.get(..len as usize))
        .ok_or(RangeError::OutOfBounds)
}
