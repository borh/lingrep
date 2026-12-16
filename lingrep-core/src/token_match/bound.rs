use compact_str::CompactString;
use std::fmt;
use std::sync::Arc;

use super::{
    AttributeKey, AttributeKind, AttributeOrdinal, BoundProjection, CharSpan, TokenInfo,
    TokenInfoTrait, TokenSchema, TokenSchemaDigest, TokenSequence,
};

/// Owned input cell for constructing one projected dense sentence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectedAttributeValue {
    Scalar(Option<CompactString>),
    StringSet(Vec<CompactString>),
}

impl ProjectedAttributeValue {
    #[must_use]
    pub fn scalar(value: impl Into<CompactString>) -> Self {
        Self::Scalar(Some(value.into()))
    }

    #[must_use]
    pub const fn missing_scalar() -> Self {
        Self::Scalar(None)
    }

    #[must_use]
    pub fn string_set<I, S>(values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<CompactString>,
    {
        Self::StringSet(values.into_iter().map(Into::into).collect())
    }
}

/// Borrowed schema-typed value from one projected row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttributeValueRef<'a> {
    Scalar(&'a str),
    StringSet(&'a [CompactString]),
}

/// Which spike-selected dense layout owns one sentence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DenseStorageKind {
    Scalars,
    Mixed,
}

/// Immutable string table and flat row-major `u32` cell array shared across
/// scalar-only sentences decoded from one V1 token block.
///
/// Cell value `0` represents an absent scalar (`None`); any non-zero `id`
/// indexes `strings[id as usize - 1]`.
#[derive(Debug, Eq, PartialEq)]
pub struct SharedScalarBlock {
    keys: Box<[AttributeKey]>,
    strings: Box<[CompactString]>,
    cells: Box<[u32]>,
}

impl SharedScalarBlock {
    /// Builds a validated shared scalar block.
    ///
    /// Returns [`BoundTokenError::ResourceAccounting`] if any non-zero cell
    /// index is out of bounds for `strings`.
    pub fn new(
        keys: Box<[AttributeKey]>,
        strings: Box<[CompactString]>,
        cells: Box<[u32]>,
    ) -> Result<Self, BoundTokenError> {
        let max_id =
            u32::try_from(strings.len()).map_err(|_| BoundTokenError::ResourceAccounting)?;
        if cells.iter().any(|&id| id > max_id) {
            return Err(BoundTokenError::ResourceAccounting);
        }
        Ok(Self {
            keys,
            strings,
            cells,
        })
    }

    /// Builds a shared scalar block whose cell indices have already been
    /// bounds-checked by the decoder.
    #[must_use]
    pub fn from_validated_parts(
        keys: Box<[AttributeKey]>,
        strings: Box<[CompactString]>,
        cells: Box<[u32]>,
    ) -> Self {
        debug_assert!(cells.iter().all(|&id| (id as usize) <= strings.len()));
        Self {
            keys,
            strings,
            cells,
        }
    }

    /// Sums the heap-allocated string capacities referenced by `cells[offset..offset + len]`.
    pub fn slice_heap_bytes(&self, offset: usize, len: usize) -> Result<usize, BoundTokenError> {
        let end = offset
            .checked_add(len)
            .filter(|&end| end <= self.cells.len())
            .ok_or(BoundTokenError::ResourceAccounting)?;
        let mut bytes = 0usize;
        for &id in &self.cells[offset..end] {
            if id != 0 {
                bytes = add_string_capacity(bytes, &self.strings[id as usize - 1])?;
            }
        }
        Ok(bytes)
    }
}

#[derive(Clone, Debug)]
enum DenseValues {
    Scalars(Box<[Option<CompactString>]>),
    IndexedScalars {
        block: Arc<SharedScalarBlock>,
        offset: u32,
        len: u32,
    },
    Mixed(Box<[AttributeCell]>),
}

impl PartialEq for DenseValues {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Scalars(left), Self::Scalars(right)) => left == right,
            (Self::Mixed(left), Self::Mixed(right)) => left == right,
            (
                Self::IndexedScalars {
                    block: left_block,
                    offset: left_offset,
                    len: left_len,
                },
                Self::IndexedScalars {
                    block: right_block,
                    offset: right_offset,
                    len: right_len,
                },
            ) => {
                if left_len != right_len {
                    return false;
                }
                if Arc::ptr_eq(left_block, right_block) && left_offset == right_offset {
                    return true;
                }
                let left_ids =
                    &left_block.cells[*left_offset as usize..(*left_offset + *left_len) as usize];
                let right_ids = &right_block.cells
                    [*right_offset as usize..(*right_offset + *right_len) as usize];
                left_ids.iter().zip(right_ids).all(|(&l, &r)| {
                    let l_str = (l != 0).then(|| left_block.strings[l as usize - 1].as_str());
                    let r_str = (r != 0).then(|| right_block.strings[r as usize - 1].as_str());
                    l_str == r_str
                })
            }
            (Self::Scalars(scalars), Self::IndexedScalars { block, offset, len })
            | (Self::IndexedScalars { block, offset, len }, Self::Scalars(scalars)) => {
                if scalars.len() != *len as usize {
                    return false;
                }
                let ids = &block.cells[*offset as usize..(*offset + *len) as usize];
                scalars.iter().zip(ids).all(|(scalar, &id)| {
                    let indexed = (id != 0).then(|| block.strings[id as usize - 1].as_str());
                    scalar.as_deref() == indexed
                })
            }
            _ => false,
        }
    }
}

impl Eq for DenseValues {}

#[derive(Clone, Debug, Eq, PartialEq)]
enum AttributeCell {
    Scalar(Option<CompactString>),
    StringSet(Box<[CompactString]>),
}

pub struct MixedTokenBuilder<'a> {
    projection: &'a BoundProjection,
    tokens: usize,
    cells: Vec<AttributeCell>,
}

impl<'a> MixedTokenBuilder<'a> {
    pub fn new(projection: &'a BoundProjection, tokens: usize) -> Result<Self, BoundTokenError> {
        let len = tokens
            .checked_mul(projection.len())
            .ok_or(BoundTokenError::ResourceAccounting)?;
        let mut cells = vec![AttributeCell::Scalar(None); len];
        for i in 0..projection.len() {
            if projection.kind(AttributeOrdinal::new(i as u8)) == Some(AttributeKind::StringSet) {
                for cell in cells.iter_mut().skip(i).step_by(projection.len()) {
                    *cell = AttributeCell::StringSet(Box::default());
                }
            }
        }
        Ok(Self {
            projection,
            tokens,
            cells,
        })
    }

    #[inline]
    pub fn store_scalar(&mut self, index: usize, value: Option<CompactString>) -> bool {
        let Some(AttributeCell::Scalar(slot)) = self.cells.get_mut(index) else {
            return false;
        };
        *slot = value;
        true
    }

    pub fn store_set(&mut self, index: usize, mut values: Vec<CompactString>) -> bool {
        let Some(AttributeCell::StringSet(slot)) = self.cells.get_mut(index) else {
            return false;
        };
        values.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        values.dedup();
        *slot = values.into_boxed_slice();
        true
    }

    pub fn finish(self) -> Result<BoundTokenSentence, BoundTokenError> {
        BoundTokenSentence::finish(
            self.projection,
            self.tokens,
            DenseValues::Mixed(self.cells.into_boxed_slice()),
        )
    }
}

/// A bounded row-major dense projection of one tokenized sentence.
#[derive(Clone)]
pub struct BoundTokenSentence {
    schema_digest: TokenSchemaDigest,
    /// Present for owned `Scalars` and `Mixed` layouts; `None` for
    /// `IndexedScalars`, which borrows `keys` from its block-shared
    /// [`SharedScalarBlock`] to avoid per-sentence atomic refcount traffic.
    keys: Option<Arc<[AttributeKey]>>,
    width: u8,
    token_count: usize,
    ordinals: [Option<AttributeOrdinal>; super::TokenAttributeIndex::COUNT],
    values: DenseValues,
    value_bytes: usize,
    /// Each token's code-point span within its sentence, when the source
    /// supplies them.
    ///
    /// Carried beside the values rather than among them because an offset is
    /// not an attribute: it is absent from the token schema, so it never
    /// reaches the schema digest and therefore never moves analysis identity.
    /// That is the whole reason offsets can ship without renaming every
    /// prepared artifact.
    ///
    /// Shared rather than cloned: a reprojection copies the values and keeps
    /// the same offsets, which do not depend on which attributes were selected.
    ///
    /// `Arc<Vec<_>>` rather than `Arc<[_]>` so the field is one thin pointer
    /// instead of a fat one. Eight bytes matters here because this type is
    /// carried inside `AdmittedCorpusEvent::Sentence`, whose size clippy
    /// bounds against its sibling variants.
    char_offsets: Option<Arc<Vec<CharSpan>>>,
    spans: Option<Arc<Vec<super::SentenceSpan>>>,
    document_links: Option<Arc<crate::corpus::document_relations::SentenceRelationLinks>>,
}

impl fmt::Debug for BoundTokenSentence {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BoundTokenSentence")
            .field("schema_digest", &self.schema_digest)
            .field("keys", &self.keys())
            .field("width", &self.width)
            .field("token_count", &self.token_count)
            .field("ordinals", &self.ordinals)
            .field("values", &self.values)
            .field("value_bytes", &self.value_bytes)
            .field("char_offsets", &self.char_offsets)
            .field("spans", &self.spans)
            .field("document_links", &self.document_links)
            .finish()
    }
}

/// One token-sized row borrowed from a [`BoundTokenSentence`].
#[derive(Clone, Copy, Debug)]
pub struct BoundToken<'a> {
    ordinals: &'a [Option<AttributeOrdinal>; super::TokenAttributeIndex::COUNT],
    values: DenseValuesRef<'a>,
}

#[derive(Clone, Copy, Debug)]
enum DenseValuesRef<'a> {
    Scalars(&'a [Option<CompactString>]),
    IndexedScalars {
        strings: &'a [CompactString],
        ids: &'a [u32],
    },
    Mixed(&'a [AttributeCell]),
}

/// Why a dense sentence could not be projected or accounted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BoundTokenError {
    InvalidSpans(String),
    SchemaMismatch {
        expected: TokenSchemaDigest,
        actual: TokenSchemaDigest,
    },
    KindMismatch {
        ordinal: AttributeOrdinal,
        expected: AttributeKind,
        actual: AttributeKind,
    },
    ResourceAccounting,
}

impl fmt::Display for BoundTokenError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSpans(message) => formatter.write_str(message),
            Self::SchemaMismatch { .. } => {
                formatter.write_str("bound projection schema does not match the token schema")
            }
            Self::KindMismatch { .. } => {
                formatter.write_str("projected value kind does not match its token schema")
            }
            Self::ResourceAccounting => {
                formatter.write_str("bound token residency accounting overflow")
            }
        }
    }
}

impl std::error::Error for BoundTokenError {}

impl DenseValues {
    fn owned_bytes(&self) -> Result<usize, BoundTokenError> {
        match self {
            Self::Scalars(values) => {
                let mut bytes = std::mem::size_of_val(values.as_ref());
                for value in values.iter().flatten() {
                    bytes = add_string_capacity(bytes, value)?;
                }
                Ok(bytes)
            }
            Self::IndexedScalars { block, offset, len } => {
                let mut bytes = (*len as usize)
                    .checked_mul(std::mem::size_of::<Option<CompactString>>())
                    .ok_or(BoundTokenError::ResourceAccounting)?;
                let ids = &block.cells[*offset as usize..(*offset + *len) as usize];
                for &id in ids {
                    if id != 0 {
                        bytes = add_string_capacity(bytes, &block.strings[id as usize - 1])?;
                    }
                }
                Ok(bytes)
            }
            Self::Mixed(values) => {
                let mut bytes = std::mem::size_of_val(values.as_ref());
                for value in values {
                    match value {
                        AttributeCell::Scalar(Some(value)) => {
                            bytes = add_string_capacity(bytes, value)?;
                        }
                        AttributeCell::Scalar(None) => {}
                        AttributeCell::StringSet(set) => {
                            bytes = bytes
                                .checked_add(std::mem::size_of_val(set.as_ref()))
                                .ok_or(BoundTokenError::ResourceAccounting)?;
                            for member in set {
                                bytes = add_string_capacity(bytes, member)?;
                            }
                        }
                    }
                }
                Ok(bytes)
            }
        }
    }
}

impl PartialEq for BoundTokenSentence {
    fn eq(&self, other: &Self) -> bool {
        self.schema_digest == other.schema_digest
            && self.width == other.width
            && self.token_count == other.token_count
            && self.ordinals == other.ordinals
            && self.value_bytes == other.value_bytes
            && self.keys() == other.keys()
            && self.values == other.values
            && self.char_offsets == other.char_offsets
            && self.spans == other.spans
            && self.document_links == other.document_links
    }
}

impl Eq for BoundTokenSentence {}

impl BoundTokenSentence {
    #[inline]
    fn keys(&self) -> &[AttributeKey] {
        if let Some(keys) = &self.keys {
            keys
        } else if let DenseValues::IndexedScalars { block, .. } = &self.values {
            &block.keys
        } else {
            &[]
        }
    }

    /// Whether this sentence's values are backed by a block-shared
    /// [`SharedScalarBlock`] (so dropping it frees no per-sentence buffer).
    #[inline]
    pub(crate) const fn is_block_shared(&self) -> bool {
        matches!(self.values, DenseValues::IndexedScalars { .. })
    }
    pub fn with_document_links(
        mut self,
        links: crate::corpus::document_relations::SentenceRelationLinks,
    ) -> Self {
        self.document_links = Some(Arc::new(links));
        self
    }

    pub fn with_spans(mut self, spans: Vec<super::SentenceSpan>) -> Result<Self, String> {
        super::SentenceSpan::validate(&spans, self.token_count)?;
        self.spans = (!spans.is_empty()).then(|| Arc::new(spans));
        Ok(self)
    }

    /// Attaches each token's sentence-relative code-point span.
    ///
    /// The caller owns the invariant that there is exactly one span per token
    /// and that they address this sentence's own text; a source that cannot
    /// establish both passes `None` rather than a partial vector, because a
    /// half-populated offset table would report positions for some tokens and
    /// silently omit others.
    #[must_use]
    pub fn with_char_offsets(mut self, offsets: Option<Arc<Vec<CharSpan>>>) -> Self {
        self.char_offsets = offsets.filter(|spans| spans.len() == self.token_count);
        self
    }

    /// Reprojects one sentence within the same source schema.
    pub fn reproject(&self, projection: &BoundProjection) -> Result<Self, BoundTokenError> {
        if self.schema_digest != projection.schema_digest() {
            return Err(BoundTokenError::SchemaMismatch {
                expected: projection.schema_digest(),
                actual: self.schema_digest,
            });
        }
        self.project_values(projection)
    }

    /// Projects a sentence onto a compatible subset schema.
    ///
    /// Unlike [`Self::reproject`], this is an intentional schema-identity
    /// transition. Every target attribute must exist with the same kind in
    /// `source_schema`; the sentence itself must be bound to that source.
    pub fn project_onto_schema(
        &self,
        source_schema: &TokenSchema,
        target: &BoundProjection,
    ) -> Result<Self, BoundTokenError> {
        if self.schema_digest != source_schema.digest() {
            return Err(BoundTokenError::SchemaMismatch {
                expected: source_schema.digest(),
                actual: self.schema_digest,
            });
        }
        for (index, (key, target_kind)) in target.keys().iter().zip(target.kinds()).enumerate() {
            let Some(source_kind) = source_schema.kind_for_key(key) else {
                return Err(BoundTokenError::SchemaMismatch {
                    expected: target.schema_digest(),
                    actual: self.schema_digest,
                });
            };
            if source_kind != *target_kind {
                return Err(BoundTokenError::KindMismatch {
                    ordinal: AttributeOrdinal::new(index as u8),
                    expected: *target_kind,
                    actual: source_kind,
                });
            }
        }
        self.project_values(target)
    }

    fn project_values(&self, target: &BoundProjection) -> Result<Self, BoundTokenError> {
        let source_ordinals: Vec<(Option<AttributeOrdinal>, AttributeKind)> = target
            .keys()
            .iter()
            .zip(target.kinds())
            .map(|(key, &kind)| {
                let ordinal = self
                    .keys()
                    .iter()
                    .position(|candidate| candidate == key)
                    .and_then(|index| u8::try_from(index).ok())
                    .map(AttributeOrdinal::new);
                (ordinal, kind)
            })
            .collect();

        let mut values = Vec::with_capacity(self.token_count * target.len());
        for token in 0..self.token_count {
            let row = self.token(token).expect("token index is in bounds");
            for (index, &(ordinal, kind)) in source_ordinals.iter().enumerate() {
                if ordinal.is_none()
                    && let Some(field) = target.annotation(index)
                    && let Some(raw) = self
                        .keys()
                        .iter()
                        .position(|key| key.as_str() == field.source())
                    && let Some(AttributeValueRef::StringSet(entries)) =
                        row.value(AttributeOrdinal::new(raw as u8))
                {
                    values.push(field.decode(entries));
                    continue;
                }
                let value = match ordinal.and_then(|ordinal| row.value(ordinal)) {
                    Some(AttributeValueRef::Scalar(value)) => {
                        ProjectedAttributeValue::scalar(value)
                    }
                    Some(AttributeValueRef::StringSet(value)) => {
                        ProjectedAttributeValue::string_set(value.iter().cloned())
                    }
                    None => match kind {
                        AttributeKind::Scalar => ProjectedAttributeValue::missing_scalar(),
                        AttributeKind::StringSet => {
                            ProjectedAttributeValue::string_set(std::iter::empty::<CompactString>())
                        }
                    },
                };
                values.push(value);
            }
        }
        Self::from_projected_attribute_values(target, self.token_count, values).map(
            |mut sentence| {
                sentence.spans.clone_from(&self.spans);
                sentence.document_links.clone_from(&self.document_links);
                sentence.with_char_offsets(self.char_offsets.clone())
            },
        )
    }

    /// Constructs a sentence from already projected row-major values.
    pub fn from_projected_values(
        projection: &BoundProjection,
        token_count: usize,
        values: Vec<Option<CompactString>>,
    ) -> Result<Self, BoundTokenError> {
        let expected = token_count
            .checked_mul(projection.len())
            .ok_or(BoundTokenError::ResourceAccounting)?;
        if values.len() != expected {
            return Err(BoundTokenError::ResourceAccounting);
        }
        if let Some((index, _)) = projection
            .kinds()
            .iter()
            .enumerate()
            .find(|(_, kind)| **kind != AttributeKind::Scalar)
        {
            return Err(BoundTokenError::KindMismatch {
                ordinal: AttributeOrdinal::new(index as u8),
                expected: AttributeKind::StringSet,
                actual: AttributeKind::Scalar,
            });
        }
        Self::finish(
            projection,
            token_count,
            DenseValues::Scalars(values.into_boxed_slice()),
        )
    }

    /// Constructs a scalar-only sentence backed by a contiguous slice of a
    /// block-shared [`SharedScalarBlock`], using a precomputed logical
    /// `value_bytes` residency charge.
    pub fn from_shared_scalar_slice(
        projection: &BoundProjection,
        token_count: usize,
        block: Arc<SharedScalarBlock>,
        offset: u32,
        len: u32,
        value_bytes: usize,
    ) -> Result<Self, BoundTokenError> {
        let expected = token_count
            .checked_mul(projection.len())
            .ok_or(BoundTokenError::ResourceAccounting)?;
        if expected != len as usize {
            return Err(BoundTokenError::ResourceAccounting);
        }
        let end = (offset as usize)
            .checked_add(len as usize)
            .ok_or(BoundTokenError::ResourceAccounting)?;
        if end > block.cells.len() || block.keys.as_ref() != projection.keys() {
            return Err(BoundTokenError::ResourceAccounting);
        }
        if let Some((index, _)) = projection
            .kinds()
            .iter()
            .enumerate()
            .find(|(_, kind)| **kind != AttributeKind::Scalar)
        {
            return Err(BoundTokenError::KindMismatch {
                ordinal: AttributeOrdinal::new(index as u8),
                expected: AttributeKind::StringSet,
                actual: AttributeKind::Scalar,
            });
        }
        Ok(Self {
            schema_digest: projection.schema_digest(),
            keys: None,
            width: u8::try_from(projection.len())
                .map_err(|_| BoundTokenError::ResourceAccounting)?,
            token_count,
            ordinals: projection.ordinal_table(),
            value_bytes,
            values: DenseValues::IndexedScalars { block, offset, len },
            char_offsets: None,
            spans: None,
            document_links: None,
        })
    }

    /// Constructs a sentence from schema-typed row-major values.
    pub fn from_projected_attribute_values(
        projection: &BoundProjection,
        token_count: usize,
        values: Vec<ProjectedAttributeValue>,
    ) -> Result<Self, BoundTokenError> {
        let expected = token_count
            .checked_mul(projection.len())
            .ok_or(BoundTokenError::ResourceAccounting)?;
        if values.len() != expected {
            return Err(BoundTokenError::ResourceAccounting);
        }
        if !projection.contains_sets() {
            let scalars = values
                .into_iter()
                .enumerate()
                .map(|(index, value)| match value {
                    ProjectedAttributeValue::Scalar(value) => Ok(value),
                    ProjectedAttributeValue::StringSet(_) => Err(BoundTokenError::KindMismatch {
                        ordinal: AttributeOrdinal::new((index % projection.len()) as u8),
                        expected: AttributeKind::Scalar,
                        actual: AttributeKind::StringSet,
                    }),
                })
                .collect::<Result<Vec<_>, _>>()?;
            return Self::finish(
                projection,
                token_count,
                DenseValues::Scalars(scalars.into_boxed_slice()),
            );
        }

        let mut cells = Vec::with_capacity(values.len());
        for (index, value) in values.into_iter().enumerate() {
            let ordinal = AttributeOrdinal::new((index % projection.len()) as u8);
            let expected = projection
                .kind(ordinal)
                .ok_or(BoundTokenError::ResourceAccounting)?;
            let cell = match (expected, value) {
                (AttributeKind::Scalar, ProjectedAttributeValue::Scalar(value)) => {
                    AttributeCell::Scalar(value)
                }
                (AttributeKind::StringSet, ProjectedAttributeValue::StringSet(mut values)) => {
                    values.sort_unstable_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
                    values.dedup();
                    AttributeCell::StringSet(values.into_boxed_slice())
                }
                (expected, ProjectedAttributeValue::Scalar(_)) => {
                    return Err(BoundTokenError::KindMismatch {
                        ordinal,
                        expected,
                        actual: AttributeKind::Scalar,
                    });
                }
                (expected, ProjectedAttributeValue::StringSet(_)) => {
                    return Err(BoundTokenError::KindMismatch {
                        ordinal,
                        expected,
                        actual: AttributeKind::StringSet,
                    });
                }
            };
            cells.push(cell);
        }
        Self::finish(
            projection,
            token_count,
            DenseValues::Mixed(cells.into_boxed_slice()),
        )
    }

    fn finish(
        projection: &BoundProjection,
        token_count: usize,
        values: DenseValues,
    ) -> Result<Self, BoundTokenError> {
        Ok(Self {
            schema_digest: projection.schema_digest(),
            keys: Some(projection.shared_keys()),
            width: u8::try_from(projection.len())
                .map_err(|_| BoundTokenError::ResourceAccounting)?,
            token_count,
            ordinals: projection.ordinal_table(),
            value_bytes: values.owned_bytes()?,
            values,
            char_offsets: None,
            spans: None,
            document_links: None,
        })
    }

    /// Projects current full tokens into one row-major backing allocation.
    pub fn project(
        projection: &BoundProjection,
        tokens: &[TokenInfo],
    ) -> Result<Self, BoundTokenError> {
        let width = projection.len();
        let value_count = tokens
            .len()
            .checked_mul(width)
            .ok_or(BoundTokenError::ResourceAccounting)?;
        let mut values = Vec::with_capacity(value_count);
        for token in tokens {
            values.extend(
                projection
                    .attributes()
                    .iter()
                    .map(|attribute| token.get(*attribute).cloned()),
            );
        }
        debug_assert_eq!(values.len(), value_count);
        Self::from_projected_values(projection, tokens.len(), values)
    }

    /// Projects tokens after checking that the caller's schema owns the projection.
    pub fn project_for_schema(
        schema: &TokenSchema,
        projection: &BoundProjection,
        tokens: &[TokenInfo],
    ) -> Result<Self, BoundTokenError> {
        if schema.digest() != projection.schema_digest() {
            return Err(BoundTokenError::SchemaMismatch {
                expected: projection.schema_digest(),
                actual: schema.digest(),
            });
        }
        Self::project(projection, tokens)
    }

    /// Returns the schema digest against which values were projected.
    #[must_use]
    pub const fn schema_digest(&self) -> TokenSchemaDigest {
        self.schema_digest
    }

    /// Returns the number of tokens.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.token_count
    }

    /// Reports whether the sentence has no tokens.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.token_count == 0
    }

    /// Returns the number of projected values per token.
    #[must_use]
    pub const fn width(&self) -> usize {
        self.width as usize
    }

    /// Returns the number of value slots in the single backing allocation.
    #[must_use]
    pub const fn backing_len(&self) -> usize {
        match &self.values {
            DenseValues::Scalars(values) => values.len(),
            DenseValues::IndexedScalars { len, .. } => *len as usize,
            DenseValues::Mixed(values) => values.len(),
        }
    }

    /// Reports the schema-selected sentence layout.
    #[must_use]
    pub const fn storage_kind(&self) -> DenseStorageKind {
        match self.values {
            DenseValues::Scalars(_) | DenseValues::IndexedScalars { .. } => {
                DenseStorageKind::Scalars
            }
            DenseValues::Mixed(_) => DenseStorageKind::Mixed,
        }
    }

    /// The ordinal under which `key` is projected, or `None` when it is not.
    #[must_use]
    pub fn ordinal(&self, key: &AttributeKey) -> Option<AttributeOrdinal> {
        self.keys()
            .iter()
            .position(|candidate| candidate == key)
            .and_then(|index| u8::try_from(index).ok())
            .map(AttributeOrdinal::new)
    }

    /// The number of scalar values and string-set members the sentence
    /// holds, and their combined length in bytes.
    #[must_use]
    pub fn value_extent(&self) -> (usize, usize) {
        let mut count = 0;
        let mut bytes = 0;
        let mut add = |value: &CompactString| {
            count += 1;
            bytes += value.len();
        };
        match &self.values {
            DenseValues::Scalars(values) => values.iter().flatten().for_each(&mut add),
            DenseValues::IndexedScalars { block, offset, len } => {
                let ids = &block.cells[*offset as usize..(*offset + *len) as usize];
                for &id in ids {
                    if id != 0 {
                        add(&block.strings[id as usize - 1]);
                    }
                }
            }
            DenseValues::Mixed(values) => {
                for value in values {
                    match value {
                        AttributeCell::Scalar(value) => value.iter().for_each(&mut add),
                        AttributeCell::StringSet(set) => set.iter().for_each(&mut add),
                    }
                }
            }
        }
        (count, bytes)
    }

    /// Borrows one projected token row.
    #[inline]
    #[must_use]
    pub fn token(&self, index: usize) -> Option<BoundToken<'_>> {
        if index >= self.token_count {
            return None;
        }
        let width = self.width();
        let start = index * width;
        Some(BoundToken {
            ordinals: &self.ordinals,
            values: match &self.values {
                DenseValues::Scalars(values) => {
                    DenseValuesRef::Scalars(&values[start..start + width])
                }
                DenseValues::IndexedScalars { block, offset, .. } => {
                    let base = *offset as usize + start;
                    DenseValuesRef::IndexedScalars {
                        strings: &block.strings,
                        ids: &block.cells[base..base + width],
                    }
                }
                DenseValues::Mixed(values) => DenseValuesRef::Mixed(&values[start..start + width]),
            },
        })
    }

    /// Estimates owned live bytes for resource accounting.
    pub fn resident_bytes(&self) -> Result<usize, BoundTokenError> {
        let mut bytes = self.value_bytes;
        if let Some(spans) = &self.spans {
            bytes = bytes
                .checked_add(spans.capacity() * std::mem::size_of::<super::SentenceSpan>())
                .ok_or(BoundTokenError::ResourceAccounting)?;
            for span in spans.iter() {
                bytes = bytes
                    .checked_add(span.kind.capacity())
                    .and_then(|n| n.checked_add(span.label.as_ref().map_or(0, String::capacity)))
                    .and_then(|n| {
                        n.checked_add(span.annotations.as_ref().map_or(0, |a| a.resident_bytes()))
                    })
                    .ok_or(BoundTokenError::ResourceAccounting)?;
            }
        }
        if let Some(links) = &self.document_links {
            bytes = bytes
                .checked_add(links.resident_bytes())
                .ok_or(BoundTokenError::ResourceAccounting)?;
        }
        if let Some(offsets) = &self.char_offsets {
            bytes = bytes
                .checked_add(offsets.capacity() * std::mem::size_of::<CharSpan>())
                .ok_or(BoundTokenError::ResourceAccounting)?;
        }
        Ok(bytes)
    }
}

impl TokenInfoTrait for BoundToken<'_> {
    fn get(&self, index: super::TokenAttributeIndex) -> Option<&CompactString> {
        let ordinal = self.ordinals[index as usize]?;
        self.scalar(ordinal)
    }
}

impl TokenSequence for BoundTokenSentence {
    fn document_links(&self) -> Option<&crate::corpus::document_relations::SentenceRelationLinks> {
        self.document_links.as_deref()
    }

    fn spans(&self) -> &[super::SentenceSpan] {
        self.spans.as_deref().map_or(&[], Vec::as_slice)
    }
    fn len(&self) -> usize {
        self.len()
    }

    fn char_span(&self, token: usize) -> Option<super::CharSpan> {
        self.char_offsets.as_ref()?.get(token).copied()
    }

    fn get(&self, token: usize, attribute: super::TokenAttributeIndex) -> Option<&CompactString> {
        let ordinal = self.ordinals[attribute as usize]?;
        let index = token
            .checked_mul(self.width())?
            .checked_add(ordinal.index())?;
        match &self.values {
            DenseValues::Scalars(values) => values.get(index)?.as_ref(),
            DenseValues::IndexedScalars { block, offset, len } => {
                if index >= *len as usize {
                    return None;
                }
                let id = block.cells[*offset as usize + index];
                (id != 0).then(|| &block.strings[id as usize - 1])
            }
            DenseValues::Mixed(values) => match values.get(index)? {
                AttributeCell::Scalar(value) => value.as_ref(),
                AttributeCell::StringSet(_) => None,
            },
        }
    }

    fn get_key(&self, token: usize, key: &AttributeKey) -> Option<&CompactString> {
        let ordinal = self
            .keys()
            .iter()
            .position(|candidate| candidate == key)
            .and_then(|index| u8::try_from(index).ok())
            .map(AttributeOrdinal::new)?;
        self.token(token)?.scalar_compact(ordinal)
    }

    fn value_key(&self, token: usize, key: &AttributeKey) -> Option<AttributeValueRef<'_>> {
        self.token(token)?.value(self.ordinal(key)?)
    }

    fn value_locator(
        &self,
        token: usize,
        locator: &super::AttributeLocator,
    ) -> Option<AttributeValueRef<'_>> {
        if let Some(ordinal) = locator.ordinal()
            && self.keys().get(ordinal.index()) == Some(locator.key())
        {
            return self.token(token)?.value(ordinal);
        }
        self.value_key(token, locator.key())
    }
}

impl<'a> BoundToken<'a> {
    /// Reads one schema-bound attribute ordinal.
    #[must_use]
    pub fn get(self, ordinal: AttributeOrdinal) -> Option<&'a str> {
        self.scalar(ordinal).map(CompactString::as_str)
    }

    /// Reads one schema-bound typed value.
    #[inline(always)]
    #[must_use]
    pub fn value(self, ordinal: AttributeOrdinal) -> Option<AttributeValueRef<'a>> {
        match self.values {
            DenseValuesRef::Scalars(values) => values
                .get(ordinal.index())?
                .as_deref()
                .map(AttributeValueRef::Scalar),
            DenseValuesRef::IndexedScalars { strings, ids } => {
                let id = *ids.get(ordinal.index())?;
                (id != 0).then(|| AttributeValueRef::Scalar(strings[id as usize - 1].as_str()))
            }
            DenseValuesRef::Mixed(values) => match values.get(ordinal.index())? {
                AttributeCell::Scalar(value) => value.as_deref().map(AttributeValueRef::Scalar),
                AttributeCell::StringSet(values) if values.is_empty() => None,
                AttributeCell::StringSet(values) => Some(AttributeValueRef::StringSet(values)),
            },
        }
    }

    #[inline]
    fn scalar(self, ordinal: AttributeOrdinal) -> Option<&'a CompactString> {
        match self.values {
            DenseValuesRef::Scalars(values) => values.get(ordinal.index())?.as_ref(),
            DenseValuesRef::IndexedScalars { strings, ids } => {
                let id = *ids.get(ordinal.index())?;
                (id != 0).then(|| &strings[id as usize - 1])
            }
            DenseValuesRef::Mixed(values) => match values.get(ordinal.index())? {
                AttributeCell::Scalar(value) => value.as_ref(),
                AttributeCell::StringSet(_) => None,
            },
        }
    }

    fn scalar_compact(self, ordinal: AttributeOrdinal) -> Option<&'a CompactString> {
        self.scalar(ordinal)
    }
}

fn add_string_capacity(bytes: usize, value: &CompactString) -> Result<usize, BoundTokenError> {
    if value.is_heap_allocated() {
        bytes
            .checked_add(value.capacity())
            .ok_or(BoundTokenError::ResourceAccounting)
    } else {
        Ok(bytes)
    }
}

#[cfg(test)]
mod reproject_tests {
    use super::*;
    use crate::token_match::SchemaAttribute;

    #[test]
    fn reproject_preserves_scalar_set_and_missing_values_by_key() {
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("dep.enhanced", AttributeKind::StringSet).unwrap(),
            SchemaAttribute::new("dep.rel", AttributeKind::Scalar).unwrap(),
        ])
        .unwrap();
        let complete = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_attribute_values(
            &complete,
            1,
            complete
                .keys()
                .iter()
                .map(|key| match key.as_str() {
                    "text" => ProjectedAttributeValue::scalar("走る"),
                    "dep.enhanced" => ProjectedAttributeValue::string_set(["0:root", "2:conj"]),
                    "dep.rel" => ProjectedAttributeValue::missing_scalar(),
                    unexpected => panic!("unexpected test schema key: {unexpected}"),
                })
                .collect(),
        )
        .unwrap();
        let subset = schema
            .bind_projection([
                AttributeKey::new("dep.rel").unwrap(),
                AttributeKey::new("dep.enhanced").unwrap(),
            ])
            .unwrap();

        let projected = sentence.reproject(&subset).unwrap();
        let token = projected.token(0).unwrap();
        assert_eq!(token.value(subset.ordinal_key("dep.rel").unwrap()), None);
        assert_eq!(
            token.value(subset.ordinal_key("dep.enhanced").unwrap()),
            Some(AttributeValueRef::StringSet(&[
                CompactString::new("0:root"),
                CompactString::new("2:conj"),
            ]))
        );
    }

    #[test]
    fn reproject_rejects_another_schema_even_when_keys_overlap() {
        let source = TokenSchema::from_keys(["text"]).unwrap();
        let source_projection = source
            .bind_projection(source.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_values(
            &source_projection,
            1,
            vec![Some("猫".into())],
        )
        .unwrap();
        let other = TokenSchema::from_keys(["text", "lemma"]).unwrap();
        let other_projection = other
            .bind_projection([AttributeKey::new("text").unwrap()])
            .unwrap();

        assert!(matches!(
            sentence.reproject(&other_projection),
            Err(BoundTokenError::SchemaMismatch { .. })
        ));
    }

    #[test]
    fn project_onto_schema_permits_a_compatible_subset_identity() {
        let source = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("dep.enhanced", AttributeKind::StringSet).unwrap(),
        ])
        .unwrap();
        let complete = source
            .bind_projection(source.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_attribute_values(
            &complete,
            1,
            vec![
                ProjectedAttributeValue::scalar("猫"),
                ProjectedAttributeValue::string_set(["0:root"]),
            ],
        )
        .unwrap()
        .with_char_offsets(Some(Arc::new(vec![CharSpan::new(2, 3)])));
        let target_schema = TokenSchema::from_keys(["text"]).unwrap();
        let target = target_schema
            .bind_projection(target_schema.keys().iter().cloned())
            .unwrap();

        let projected = sentence.project_onto_schema(&source, &target).unwrap();
        assert_eq!(projected.schema_digest(), target_schema.digest());
        assert_eq!(
            TokenSequence::char_span(&projected, 0),
            Some(CharSpan::new(2, 3))
        );
        assert_eq!(
            projected
                .token(0)
                .unwrap()
                .get(target.ordinal_key("text").unwrap()),
            Some("猫")
        );
    }

    #[test]
    fn resident_bytes_counts_cells_heap_strings_sets_and_offsets() {
        let heap = "あ".repeat(20);
        let cell = std::mem::size_of::<Option<CompactString>>();

        let scalars = TokenSchema::from_keys(["text", "lemma"]).unwrap();
        let projection = scalars
            .bind_projection(scalars.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_values(
            &projection,
            2,
            vec![Some("猫".into()), Some(heap.as_str().into()), None, None],
        )
        .unwrap();
        assert_eq!(sentence.resident_bytes(), Ok(4 * cell + heap.len()));
        let offsets = Arc::new(vec![CharSpan::new(0, 1), CharSpan::new(1, 21)]);
        assert_eq!(
            sentence.with_char_offsets(Some(offsets)).resident_bytes(),
            Ok(4 * cell + heap.len() + 2 * std::mem::size_of::<CharSpan>())
        );

        let mixed = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("dep.enhanced", AttributeKind::StringSet).unwrap(),
        ])
        .unwrap();
        let projection = mixed.bind_projection(mixed.keys().iter().cloned()).unwrap();
        let sentence = BoundTokenSentence::from_projected_attribute_values(
            &projection,
            1,
            vec![
                ProjectedAttributeValue::scalar(heap.as_str()),
                ProjectedAttributeValue::string_set(["0:root", heap.as_str()]),
            ],
        )
        .unwrap();
        assert_eq!(
            sentence.resident_bytes(),
            Ok(2 * std::mem::size_of::<AttributeCell>()
                + 2 * std::mem::size_of::<CompactString>()
                + 2 * heap.len())
        );
    }

    #[test]
    fn value_locator_uses_bound_ordinal_and_falls_back_when_projection_differs() {
        use crate::token_match::AttributeLocator;

        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("dep.enhanced", AttributeKind::StringSet).unwrap(),
            SchemaAttribute::new("dep.rel", AttributeKind::Scalar).unwrap(),
        ])
        .unwrap();
        let complete = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_attribute_values(
            &complete,
            1,
            complete
                .keys()
                .iter()
                .map(|key| match key.as_str() {
                    "text" => ProjectedAttributeValue::scalar("走る"),
                    "dep.enhanced" => ProjectedAttributeValue::string_set(["0:root"]),
                    "dep.rel" => ProjectedAttributeValue::scalar("root"),
                    unexpected => panic!("unexpected test schema key: {unexpected}"),
                })
                .collect(),
        )
        .unwrap();

        let text_key = AttributeKey::new("text").unwrap();
        let enhanced_key = AttributeKey::new("dep.enhanced").unwrap();
        let rel_key = AttributeKey::new("dep.rel").unwrap();

        // Bound to matching projection ordinals.
        let bound_text = AttributeLocator::for_projection(text_key.clone(), &complete);
        assert_eq!(bound_text.ordinal(), complete.ordinal_key("text"));
        let mut bound_enhanced = AttributeLocator::symbolic(enhanced_key.clone());
        bound_enhanced.bind(complete.ordinal_key("dep.enhanced").unwrap());
        assert_eq!(
            TokenSequence::value_locator(&sentence, 0, &bound_text),
            Some(AttributeValueRef::Scalar("走る"))
        );
        assert_eq!(
            TokenSequence::value_locator(&sentence, 0, &bound_enhanced),
            Some(AttributeValueRef::StringSet(&[CompactString::new(
                "0:root"
            )]))
        );

        // Bound to a different ordinal than this sentence's layout: falls back to key lookup.
        let mut mismatched_rel = AttributeLocator::symbolic(rel_key);
        let wrong_ordinal = complete.ordinal_key("text").unwrap();
        assert_ne!(wrong_ordinal, complete.ordinal_key("dep.rel").unwrap());
        mismatched_rel.bind(wrong_ordinal);
        assert_eq!(
            TokenSequence::value_locator(&sentence, 0, &mismatched_rel),
            Some(AttributeValueRef::Scalar("root"))
        );

        // Symbolic (unbound) locator and absent key.
        let symbolic = AttributeLocator::symbolic(text_key);
        assert_eq!(
            TokenSequence::value_locator(&sentence, 0, &symbolic),
            Some(AttributeValueRef::Scalar("走る"))
        );
        let absent =
            AttributeLocator::for_projection(AttributeKey::new("lemma").unwrap(), &complete);
        assert_eq!(absent.ordinal(), None);
        assert_eq!(TokenSequence::value_locator(&sentence, 0, &absent), None);
    }

    #[test]
    fn shared_scalar_block_matches_owned_scalars_logically_and_in_residency() {
        let schema = TokenSchema::from_keys(["text", "lemma"]).unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let long = "a".repeat(40);
        let owned = BoundTokenSentence::from_projected_values(
            &projection,
            2,
            vec![
                Some(CompactString::new("犬")),
                None,
                Some(CompactString::new(&long)),
                Some(CompactString::new("犬")),
            ],
        )
        .unwrap();

        let block = Arc::new(
            SharedScalarBlock::new(
                projection.keys().into(),
                vec![CompactString::new("犬"), CompactString::new(&long)].into_boxed_slice(),
                vec![1, 0, 2, 1].into_boxed_slice(),
            )
            .unwrap(),
        );
        let value_bytes =
            4 * std::mem::size_of::<Option<CompactString>>() + CompactString::new(&long).capacity();
        let shared =
            BoundTokenSentence::from_shared_scalar_slice(&projection, 2, block, 0, 4, value_bytes)
                .unwrap();

        assert_eq!(shared, owned);
        assert_eq!(shared.storage_kind(), DenseStorageKind::Scalars);
        assert_eq!(shared.backing_len(), 4);
        assert_eq!(shared.resident_bytes(), owned.resident_bytes());
        assert_eq!(shared.value_extent(), owned.value_extent());
        let text_ord = projection.ordinal_key("text").unwrap();
        let lemma_ord = projection.ordinal_key("lemma").unwrap();
        assert_eq!(shared.token(0).unwrap().get(text_ord), Some("犬"));
        assert_eq!(shared.token(0).unwrap().get(lemma_ord), None);
        assert_eq!(shared.token(1).unwrap().get(text_ord), Some(long.as_str()));
        assert_eq!(shared.token(1).unwrap().get(lemma_ord), Some("犬"));
    }
}
