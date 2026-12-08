use std::fmt;
use std::sync::Arc;

use serde::de::{Error, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{MAX_SUBTREE_WIDTH, MAX_WIDTH, Sequence, Symbol, dependency::Tree, io};

pub(super) const LIST_END: u8 = 0;
const TEXT_END: u8 = 1;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct PackedKey(Box<[u8]>);

#[derive(Default)]
pub(super) struct KeyEncoder(Vec<u8>);

impl KeyEncoder {
    pub(super) fn sequence(&mut self, sequence: &[Symbol]) -> PackedKey {
        self.0.clear();
        let bytes = &mut self.0;
        for symbol in sequence {
            match symbol {
                Symbol::Scalar { value, lexical } => {
                    bytes.push(1);
                    write_text(bytes, value);
                    bytes.push(u8::from(*lexical));
                }
                Symbol::Tuple(values) => {
                    bytes.push(2);
                    write_values(bytes, values);
                }
            }
        }
        PackedKey(bytes.as_slice().into())
    }

    pub(super) fn tree(&mut self, tree: &Tree) -> PackedKey {
        self.0.clear();
        tree.write_key(&mut self.0);
        PackedKey(self.0.as_slice().into())
    }
}

impl PackedKey {
    pub(super) fn decode_sequence(&self) -> io::Result<Sequence> {
        let mut read = KeyReader(&self.0);
        let mut symbols = Vec::new();
        while !read.0.is_empty() {
            if symbols.len() == usize::from(MAX_WIDTH) {
                return Err(invalid_key());
            }
            symbols.push(match read.byte()? {
                1 => Symbol::Scalar {
                    value: read.text()?,
                    lexical: match read.byte()? {
                        0 => false,
                        1 => true,
                        _ => return Err(invalid_key()),
                    },
                },
                2 => Symbol::Tuple(read.values()?),
                _ => return Err(invalid_key()),
            });
        }
        Ok(symbols)
    }

    pub(super) fn decode_tree(&self) -> io::Result<Tree> {
        let mut read = KeyReader(&self.0);
        let mut remaining = MAX_SUBTREE_WIDTH;
        let tree = Tree::read_key(&mut read, &mut remaining)?;
        if !read.0.is_empty() {
            return Err(invalid_key());
        }
        Ok(tree)
    }
}

impl Serialize for PackedKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for PackedKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Bytes;

        impl Visitor<'_> for Bytes {
            type Value = PackedKey;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a packed mining key")
            }

            fn visit_bytes<E: Error>(self, bytes: &[u8]) -> Result<PackedKey, E> {
                Ok(PackedKey(bytes.into()))
            }

            fn visit_byte_buf<E: Error>(self, bytes: Vec<u8>) -> Result<PackedKey, E> {
                Ok(PackedKey(bytes.into_boxed_slice()))
            }
        }

        deserializer.deserialize_bytes(Bytes)
    }
}

// UTF-8 bytes top out at 0xF4. Shifting them leaves two delimiters that sort
// before value bytes, so a shorter string or list sorts before its extensions.
pub(super) fn write_text(bytes: &mut Vec<u8>, value: &str) {
    bytes.extend(value.bytes().map(|byte| byte + 2));
    bytes.push(TEXT_END);
}

pub(super) fn write_values(bytes: &mut Vec<u8>, values: &[Arc<str>]) {
    for value in values {
        write_text(bytes, value);
    }
    bytes.push(LIST_END);
}

pub(super) struct KeyReader<'a>(&'a [u8]);

impl KeyReader<'_> {
    fn byte(&mut self) -> io::Result<u8> {
        let (&byte, rest) = self.0.split_first().ok_or_else(invalid_key)?;
        self.0 = rest;
        Ok(byte)
    }

    pub(super) fn next_list_item(&mut self) -> io::Result<bool> {
        match self.0.split_first() {
            Some((&LIST_END, rest)) => {
                self.0 = rest;
                Ok(false)
            }
            Some(_) => Ok(true),
            None => Err(invalid_key()),
        }
    }

    pub(super) fn text(&mut self) -> io::Result<Arc<str>> {
        let end = self
            .0
            .iter()
            .position(|&byte| byte <= TEXT_END)
            .ok_or_else(invalid_key)?;
        let (text, rest) = self.0.split_at(end);
        if rest[0] != TEXT_END {
            return Err(invalid_key());
        }
        self.0 = &rest[1..];
        let bytes = text.iter().map(|&byte| byte - 2).collect();
        let text = String::from_utf8(bytes).map_err(io::Error::other)?;
        Ok(Arc::from(text))
    }

    pub(super) fn values(&mut self) -> io::Result<Arc<[Arc<str>]>> {
        let mut values = Vec::new();
        while self.next_list_item()? {
            values.push(self.text()?);
        }
        Ok(values.into())
    }
}

pub(super) fn invalid_key() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid packed mining key")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_keys_round_trip_in_pattern_order() {
        let mut encoder = KeyEncoder::default();
        let mut sequences = vec![vec![]];
        let mut trees = Vec::new();
        for value in [
            "",
            "a",
            "a\0",
            "a\0\u{1}",
            "a\u{1}",
            "a\u{2}",
            "aa",
            "é",
            "猫",
            "\u{10ffff}",
        ] {
            let symbol = Symbol::Scalar {
                value: Arc::from(value),
                lexical: false,
            };
            sequences.push(vec![symbol.clone()]);
            sequences.push(vec![symbol.clone(), symbol]);
            sequences.push(vec![Symbol::Scalar {
                value: Arc::from(value),
                lexical: true,
            }]);
            sequences.push(vec![Symbol::Tuple([Arc::from(value)].into())]);
            sequences.push(vec![Symbol::Tuple(
                [Arc::from(value), Arc::from("")].into(),
            )]);

            for (values, children) in [
                (vec![value], serde_json::json!([])),
                (vec![value, ""], serde_json::json!([])),
                (
                    vec!["a"],
                    serde_json::json!([{"relation": value, "node": {"values": [value], "children": []}}]),
                ),
            ] {
                let tree: Tree = serde_json::from_value(
                    serde_json::json!({"values": values, "children": children}),
                )
                .expect("test tree");
                let key = encoder.tree(&tree);
                assert_eq!(key.decode_tree().expect("packed tree"), tree);
                trees.push((tree, key));
            }
        }
        for (left, left_key) in &trees {
            for (right, right_key) in &trees {
                assert_eq!(left.cmp(right), left_key.cmp(right_key));
            }
        }
        for left in &sequences {
            let key = encoder.sequence(left);
            assert_eq!(&key.decode_sequence().expect("packed sequence"), left);
            for right in &sequences {
                assert_eq!(left.cmp(right), key.cmp(&encoder.sequence(right)));
            }
        }
    }
}
