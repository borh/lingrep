//! Equality and ordering of logical groups across the scan and the spill files.
//! Compare the complete schema before any values. A scalar is the same key
//! whether it came from an ordinary field or a lexical projection.

use super::{
    CompactString, Hash, Hasher, LexicalProjectedKeyField, LexicalProjectedKeyValue, Ordering,
    OwnedAggregationInput, ProjectedKeyField, StoredGroup, StoredLexicalValue, SummaryPartition,
    ValueId,
};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Kind {
    Surface,
    Unit,
    Term,
    Key,
    // A frozen vocabulary never assigns an ID to a new text key. Before
    // final ordering, shards convert all keys to the same representation.
    Text,
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Value<'a, T> {
    Scalar(&'a T),
    Segments(&'a [T]),
}

pub(super) trait NamedField {
    fn name(&self) -> &CompactString;
}

impl NamedField for ProjectedKeyField {
    fn name(&self) -> &CompactString {
        &self.name
    }
}

impl NamedField for LexicalProjectedKeyField {
    fn name(&self) -> &CompactString {
        &self.name
    }
}

trait Cell {
    type Item: Ord;
    fn value(&self) -> Value<'_, Self::Item>;
}

impl Cell for ProjectedKeyField {
    type Item = String;
    fn value(&self) -> Value<'_, String> {
        Value::Scalar(&self.value)
    }
}

impl Cell for LexicalProjectedKeyField {
    type Item = String;
    fn value(&self) -> Value<'_, String> {
        match &self.value {
            LexicalProjectedKeyValue::Scalar(v) => Value::Scalar(v),
            LexicalProjectedKeyValue::Segments(v) => Value::Segments(v),
        }
    }
}

impl Cell for ValueId {
    type Item = ValueId;
    fn value(&self) -> Value<'_, ValueId> {
        Value::Scalar(self)
    }
}

impl Cell for StoredLexicalValue {
    type Item = ValueId;
    fn value(&self) -> Value<'_, ValueId> {
        match self {
            Self::Scalar(v) => Value::Scalar(v),
            Self::Segments(v) => Value::Segments(v),
        }
    }
}

fn values_cmp<A: Cell, B: Cell<Item = A::Item>>(a: &[A], b: &[B]) -> Ordering {
    a.iter().map(Cell::value).cmp(b.iter().map(Cell::value))
}

fn fields_cmp<A: NamedField + Cell<Item = String>, B: NamedField + Cell<Item = String>>(
    a: &[A],
    b: &[B],
) -> Ordering {
    a.iter()
        .map(NamedField::name)
        .cmp(b.iter().map(NamedField::name))
        .then_with(|| values_cmp(a, b))
}

impl OwnedAggregationInput {
    fn kind(&self) -> Kind {
        match self {
            Self::Surface(_) => Kind::Surface,
            Self::Unit(_) => Kind::Unit,
            Self::Term(_) => Kind::Term,
            Self::Key(_) | Self::LexicalKey(_) => Kind::Key,
        }
    }
}

impl StoredGroup {
    fn kind(&self) -> Kind {
        match self {
            Self::Surface(_) => Kind::Surface,
            Self::Unit(_) => Kind::Unit,
            Self::Term(_) => Kind::Term,
            Self::Key { .. } | Self::LexicalKey { .. } => Kind::Key,
            Self::Text(_) => Kind::Text,
        }
    }
}

impl Ord for OwnedAggregationInput {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Surface(a), Self::Surface(b)) | (Self::Unit(a), Self::Unit(b)) => a.cmp(b),
            (Self::Term(a), Self::Term(b)) => a.cmp(b),
            (Self::Key(a), Self::Key(b)) => fields_cmp(a, b),
            (Self::LexicalKey(a), Self::LexicalKey(b)) => fields_cmp(a, b),
            (Self::Key(a), Self::LexicalKey(b)) => fields_cmp(a, b),
            (Self::LexicalKey(a), Self::Key(b)) => fields_cmp(a, b),
            _ => self.kind().cmp(&other.kind()),
        }
    }
}

impl Ord for StoredGroup {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Surface(a), Self::Surface(b))
            | (Self::Unit(a), Self::Unit(b))
            | (Self::Term(a), Self::Term(b)) => a.cmp(b),
            (
                Self::Key {
                    schema: x,
                    values: a,
                },
                Self::Key {
                    schema: y,
                    values: b,
                },
            ) => x.cmp(y).then_with(|| a.cmp(b)),
            (
                Self::LexicalKey {
                    schema: x,
                    values: a,
                },
                Self::LexicalKey {
                    schema: y,
                    values: b,
                },
            ) => x.cmp(y).then_with(|| a.cmp(b)),
            (
                Self::Key {
                    schema: x,
                    values: a,
                },
                Self::LexicalKey {
                    schema: y,
                    values: b,
                },
            ) => x.cmp(y).then_with(|| values_cmp(a, b)),
            (
                Self::LexicalKey {
                    schema: x,
                    values: a,
                },
                Self::Key {
                    schema: y,
                    values: b,
                },
            ) => x.cmp(y).then_with(|| values_cmp(a, b)),
            _ => self.kind().cmp(&other.kind()),
        }
    }
}

fn hash_fields(
    fields: &[impl NamedField + Cell<Item = String>],
    hasher: &mut rustc_hash::FxHasher,
) {
    for field in fields {
        field.name().as_str().hash(hasher);
    }
    for field in fields {
        match field.value() {
            Value::Scalar(value) => {
                0_u8.hash(hasher);
                value.hash(hasher);
            }
            Value::Segments(segments) => {
                1_u8.hash(hasher);
                segments.hash(hasher);
            }
        }
    }
}

pub(super) fn shard_hash(partition: SummaryPartition, group: &OwnedAggregationInput) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    partition.hash(&mut hasher);
    (group.kind() as u8).hash(&mut hasher);
    match group {
        OwnedAggregationInput::Surface(v) | OwnedAggregationInput::Unit(v) => v.hash(&mut hasher),
        OwnedAggregationInput::Term(v) => v.as_str().hash(&mut hasher),
        OwnedAggregationInput::Key(fields) => hash_fields(fields, &mut hasher),
        OwnedAggregationInput::LexicalKey(fields) => hash_fields(fields, &mut hasher),
    }
    hasher.finish()
}
impl PartialEq for StoredGroup {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for StoredGroup {}

impl PartialOrd for StoredGroup {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for OwnedAggregationInput {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for OwnedAggregationInput {}

impl PartialOrd for OwnedAggregationInput {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
