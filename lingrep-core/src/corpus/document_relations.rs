use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::token_match::SentenceSpan;

const MAX_NAME_BYTES: usize = 256;
const MAX_SENTENCE_ID_BYTES: usize = 1024;
pub const MAX_RELATION_COMMENT_BYTES: usize = 1 << 20;

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, Hash, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum RelationLayer {
    Pas,
    Bridging,
    Coreference,
    Discourse,
}

impl RelationLayer {
    pub const fn span_kind(self) -> &'static str {
        match self {
            Self::Pas | Self::Bridging | Self::Coreference => "knp.base_phrase",
            Self::Discourse => "knp.clause",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelationTarget {
    Span { sentence: String, span: u32 },
    ExcludedSpan { sentence: String, span: u32 },
    Referent { referent: String },
    Unresolved { reference: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentRelation {
    pub layer: RelationLayer,
    pub label: String,
    pub source_span: u32,
    pub target: RelationTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
}

impl DocumentRelation {
    fn heap_bytes(&self) -> usize {
        let target = match &self.target {
            RelationTarget::Span { sentence, .. }
            | RelationTarget::ExcludedSpan { sentence, .. } => sentence.capacity(),
            RelationTarget::Referent { referent } => referent.capacity(),
            RelationTarget::Unresolved { reference } => reference.capacity(),
        };
        target
            + self.label.capacity()
            + [&self.argument_type, &self.mode, &self.tag]
                .into_iter()
                .flatten()
                .map(String::capacity)
                .sum::<usize>()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MembershipKind {
    Identity,
    Nonidentical,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EntityMembership {
    pub entity: u32,
    pub span: u32,
    pub membership: MembershipKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referent: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntityPeer {
    pub anchor_span: u32,
    pub sentence: u64,
    pub span: u32,
    pub membership: MembershipKind,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DocumentLinkRequirements {
    pub relations: bool,
    pub entity_memberships: bool,
    pub check_observation: bool,
    /// A catalog reads a linked span's head or surface, so the source must
    /// supply [`SentenceRelationLinks::peer_sentences`].
    pub peer_tokens: bool,
}

impl DocumentLinkRequirements {
    pub fn is_empty(self) -> bool {
        !self.relations && !self.entity_memberships
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SentenceRelations {
    version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observed: Vec<RelationLayer>,
    pub edges: Vec<DocumentRelation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<EntityMembership>,
}

impl SentenceRelations {
    pub fn new(observed: Vec<RelationLayer>, edges: Vec<DocumentRelation>) -> Self {
        Self {
            version: 1,
            observed,
            edges,
            entities: Vec::new(),
        }
    }

    pub fn resident_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.observed.capacity() * std::mem::size_of::<RelationLayer>()
            + self.entities.capacity() * std::mem::size_of::<EntityMembership>()
            + self
                .entities
                .iter()
                .filter_map(|item| item.referent.as_ref())
                .map(String::capacity)
                .sum::<usize>()
            + self.edges.capacity() * std::mem::size_of::<DocumentRelation>()
            + self
                .edges
                .iter()
                .map(DocumentRelation::heap_bytes)
                .sum::<usize>()
    }

    pub(super) fn validate(
        &mut self,
        sentence: Option<&str>,
        spans: &[SentenceSpan],
    ) -> Result<(), String> {
        if self.version != 1 {
            return Err("unsupported lingrep_relations version".into());
        }
        let sentence = sentence
            .filter(|id| valid_name(id, MAX_SENTENCE_ID_BYTES))
            .ok_or("lingrep_relations requires a usable sent_id")?;
        self.observed.sort_unstable();
        if self.observed.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("duplicate observed relation layer".into());
        }
        self.entities
            .sort_unstable_by_key(|item| (item.span, item.entity));
        if self
            .entities
            .windows(2)
            .any(|pair| (pair[0].span, pair[0].entity) == (pair[1].span, pair[1].entity))
        {
            return Err("duplicate mention membership in one entity".into());
        }
        for item in &self.entities {
            validate_span(spans, item.span, RelationLayer::Coreference)?;
            if item
                .referent
                .as_deref()
                .is_some_and(|name| !valid_name(name, MAX_NAME_BYTES))
            {
                return Err("invalid entity referent".into());
            }
        }
        for edge in &self.edges {
            validate_span(spans, edge.source_span, edge.layer)?;
            if !valid_name(&edge.label, MAX_NAME_BYTES)
                || [&edge.argument_type, &edge.mode, &edge.tag]
                    .into_iter()
                    .flatten()
                    .any(|value| !valid_name(value, MAX_NAME_BYTES))
            {
                return Err("invalid relation label or property".into());
            }
            match &edge.target {
                RelationTarget::Span {
                    sentence: target,
                    span,
                } => {
                    if !valid_name(target, MAX_SENTENCE_ID_BYTES) {
                        return Err("invalid relation target sentence ID".into());
                    }
                    if target == sentence {
                        validate_span(spans, *span, edge.layer)?;
                    }
                }
                RelationTarget::ExcludedSpan { sentence, .. } => {
                    if !valid_name(sentence, MAX_SENTENCE_ID_BYTES) {
                        return Err("invalid excluded relation target sentence ID".into());
                    }
                }
                RelationTarget::Referent { referent } => {
                    if edge.layer == RelationLayer::Discourse
                        || !valid_name(referent, MAX_NAME_BYTES)
                    {
                        return Err("invalid relation referent".into());
                    }
                }
                RelationTarget::Unresolved { reference } => {
                    if !valid_name(reference, MAX_SENTENCE_ID_BYTES) {
                        return Err("invalid unresolved relation reference".into());
                    }
                }
            }
        }
        Ok(())
    }
}

fn valid_name(name: &str, limit: usize) -> bool {
    !name.trim().is_empty() && name.len() <= limit && !name.chars().any(char::is_control)
}

fn validate_span(
    spans: &[SentenceSpan],
    id: u32,
    layer: RelationLayer,
) -> Result<&SentenceSpan, String> {
    spans
        .get(id as usize)
        .filter(|span| span.kind == layer.span_kind())
        .ok_or_else(|| {
            format!(
                "relation endpoint span {id} must be a {} span",
                layer.span_kind()
            )
        })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredRelation {
    pub edge_ordinal: u64,
    pub source_sentence: u64,
    pub target_sentence: Option<u64>,
    pub annotation: DocumentRelation,
}

#[derive(
    Clone, Debug, Deserialize, Eq, Hash, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DocumentEndpoint {
    Span {
        sentence_ordinal: u64,
        span_id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<EndpointSpan>,
    },
    Referent {
        referent: String,
    },
}

#[derive(
    Clone, Debug, Deserialize, Eq, Hash, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
pub struct EndpointSpan {
    pub start: usize,
    pub end: usize,
    pub surface: String,
}

impl std::fmt::Display for DocumentEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Span {
                sentence_ordinal,
                span_id,
                span,
            } => match span {
                Some(s) => write!(
                    f,
                    "{} ({sentence_ordinal}:{span_id} · {}..{})",
                    s.surface, s.start, s.end
                ),
                None => write!(f, "{sentence_ordinal}:{span_id}"),
            },
            Self::Referent { referent } => f.write_str(referent),
        }
    }
}

impl DocumentEndpoint {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Span { span, .. } => span.as_ref().map_or(0, |s| s.surface.capacity()),
            Self::Referent { referent } => referent.capacity(),
        }
    }
}

#[derive(
    Clone, Debug, Deserialize, Eq, Hash, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
pub struct DocumentEdge {
    pub edge_ordinal: u64,
    pub layer: RelationLayer,
    pub label: String,
    pub source: DocumentEndpoint,
    pub target: DocumentEndpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
}

#[derive(
    Clone, Debug, Deserialize, Eq, Hash, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DocumentBinding {
    Endpoint { endpoint: DocumentEndpoint },
    Edge { edge: Box<DocumentEdge> },
}

impl std::fmt::Display for DocumentBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Endpoint { endpoint } => write!(f, "{endpoint}"),
            Self::Edge { edge } => write!(
                f,
                "{} → {} (#{} {})",
                edge.source, edge.target, edge.edge_ordinal, edge.label
            ),
        }
    }
}

impl DocumentBinding {
    pub fn resident_bytes(&self) -> usize {
        let heap = match self {
            Self::Endpoint { endpoint } => endpoint.heap_bytes(),
            Self::Edge { edge } => {
                std::mem::size_of::<DocumentEdge>()
                    + edge.source.heap_bytes()
                    + edge.target.heap_bytes()
                    + edge.label.capacity()
                    + [&edge.argument_type, &edge.mode, &edge.tag]
                        .into_iter()
                        .flatten()
                        .map(String::capacity)
                        .sum::<usize>()
            }
        };
        std::mem::size_of::<Self>() + heap
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SentenceRelationLinks {
    pub sentence: u64,
    pub observed: Option<Box<[RelationLayer]>>,
    pub edges: Box<[StoredRelation]>,
    pub peers: Box<[EntityPeer]>,
    /// The other sentences that `edges` and `peers` reach, decoded with the
    /// anchor sentence's projection and sorted by corpus sentence ordinal.
    /// Empty unless [`DocumentLinkRequirements::peer_tokens`] was requested.
    pub peer_sentences: Box<[(u64, crate::token_match::BoundTokenSentence)]>,
}

impl SentenceRelationLinks {
    pub(crate) fn resident_bytes(&self) -> usize {
        let peer_sentences = self.peer_sentences.iter().fold(
            std::mem::size_of_val(self.peer_sentences.as_ref()),
            |bytes, (_, sentence)| {
                bytes.saturating_add(sentence.resident_bytes().unwrap_or(usize::MAX))
            },
        );
        (std::mem::size_of::<Self>()
            + self.observed.as_deref().map_or(0, std::mem::size_of_val)
            + std::mem::size_of_val(self.edges.as_ref())
            + std::mem::size_of_val(self.peers.as_ref())
            + self
                .edges
                .iter()
                .map(|row| row.annotation.heap_bytes())
                .sum::<usize>())
        .saturating_add(peer_sentences)
    }

    /// The other sentences the links reach, in ascending ordinal order.
    pub fn peer_sentence_ordinals(&self) -> Vec<u64> {
        let mut ordinals: Vec<u64> = self
            .edges
            .iter()
            .map(|row| {
                if row.source_sentence == self.sentence {
                    row.target_sentence.unwrap_or(self.sentence)
                } else {
                    row.source_sentence
                }
            })
            .chain(self.peers.iter().map(|peer| peer.sentence))
            .filter(|&ordinal| ordinal != self.sentence)
            .collect();
        ordinals.sort_unstable();
        ordinals.dedup();
        ordinals
    }

    pub(crate) fn peer_sentence(
        &self,
        ordinal: u64,
    ) -> Option<&crate::token_match::BoundTokenSentence> {
        self.peer_sentences
            .binary_search_by_key(&ordinal, |(ordinal, _)| *ordinal)
            .ok()
            .map(|index| &self.peer_sentences[index].1)
    }
}
