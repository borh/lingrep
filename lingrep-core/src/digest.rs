//! The lowercase hexadecimal spelling of 32-byte digests.

/// Spells `bytes` as 64 lowercase hexadecimal digits.
pub fn encode_digest(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Parses 64 lowercase hexadecimal digits (`[0-9a-f]`) as produced by
/// [`encode_digest`]. Returns `None` for any other input, including uppercase
/// digits and signs.
pub fn decode_digest(value: &str) -> Option<[u8; 32]> {
    let (pairs, rest) = value.as_bytes().as_chunks::<2>();
    if pairs.len() != 32 || !rest.is_empty() {
        return None;
    }
    let mut digest = [0_u8; 32];
    for (byte, [high, low]) in digest.iter_mut().zip(pairs) {
        *byte = (nibble(*high)? << 4) | nibble(*low)?;
    }
    Some(digest)
}

const fn nibble(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_digest, encode_digest};

    #[test]
    fn decoding_inverts_encoding() {
        let bytes = std::array::from_fn(|index| (index * 37) as u8);
        assert_eq!(decode_digest(&encode_digest(&bytes)), Some(bytes));
    }

    #[test]
    fn only_64_lowercase_hex_digits_decode() {
        for value in [
            "0A".repeat(32),
            "+a".repeat(32),
            "-a".repeat(32),
            " a".repeat(32),
            "0a".repeat(31),
            "0a".repeat(33),
            format!("{}0", "0a".repeat(31)),
            format!("{}é", "0a".repeat(31)),
        ] {
            assert_eq!(decode_digest(&value), None, "{value}");
        }
    }
}
