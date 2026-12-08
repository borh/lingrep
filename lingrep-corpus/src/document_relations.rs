use lingrep_core::corpus::document_relations::{
    EntityMembership, EntityPeer, MembershipKind, RelationLayer, RelationTarget, SentenceRelations,
    StoredRelation,
};
use lingrep_core::token_match::SentenceSpan;
use sqlx::{Row, SqliteConnection, SqlitePool};

use crate::{CorpusError, SentenceLocation};

const COMPONENT: &str = "provenance.sqlite";
const SCHEMA: &str = "
CREATE TABLE relation_sentences (
    sentence INTEGER PRIMARY KEY,
    document INTEGER NOT NULL,
    sent_id TEXT NOT NULL,
    spans TEXT NOT NULL,
    observed TEXT NOT NULL,
    UNIQUE(document, sent_id)
);
CREATE TABLE document_relations (
    id INTEGER PRIMARY KEY,
    source INTEGER NOT NULL REFERENCES relation_sentences(sentence),
    target INTEGER REFERENCES relation_sentences(sentence),
    target_sent_id TEXT,
    target_span INTEGER,
    target_kind TEXT,
    edge TEXT NOT NULL
);
CREATE INDEX document_relations_source ON document_relations(source, id);
CREATE INDEX document_relations_target ON document_relations(target, id) WHERE target IS NOT NULL;
CREATE TABLE entity_memberships (
    sentence INTEGER NOT NULL REFERENCES relation_sentences(sentence),
    document INTEGER NOT NULL,
    entity INTEGER NOT NULL,
    span INTEGER NOT NULL,
    nonidentical INTEGER NOT NULL,
    referent TEXT,
    PRIMARY KEY(sentence, span, entity)
) WITHOUT ROWID;
CREATE INDEX entity_mentions ON entity_memberships(document, entity, sentence, span, nonidentical);

";

pub(super) struct RelationRecord {
    payload: String,
}

impl RelationRecord {
    pub(super) fn new(
        sent_id: &str,
        spans: &[SentenceSpan],
        relations: &SentenceRelations,
    ) -> Result<Self, CorpusError> {
        let payload = serde_json::to_string(&(sent_id, spans, relations)).map_err(format_error)?;
        Ok(Self { payload })
    }

    pub(super) fn bytes(&self) -> usize {
        self.payload.len()
    }

    async fn insert(
        &self,
        connection: &mut SqliteConnection,
        location: &SentenceLocation,
    ) -> Result<(), CorpusError> {
        let (sent_id, spans, relations): (String, Vec<SentenceSpan>, SentenceRelations) =
            serde_json::from_str(&self.payload).map_err(format_error)?;
        let sentence = index(location.corpus_sentence_ordinal)?;
        let document = index(location.document_id.get())?;
        sqlx::query(
            "INSERT INTO relation_sentences(sentence,document,sent_id,spans,observed)
             VALUES(?,?,?,?,?)",
        )
        .bind(sentence)
        .bind(document)
        .bind(&sent_id)
        .bind(serde_json::to_string(&spans).map_err(format_error)?)
        .bind(serde_json::to_string(&relations.observed).map_err(format_error)?)
        .execute(&mut *connection)
        .await
        .map_err(format_error)?;
        for member in &relations.entities {
            sqlx::query(
                "INSERT INTO entity_memberships(sentence,document,entity,span,nonidentical,referent)
                 VALUES(?,?,?,?,?,?)",
            )
            .bind(sentence)
            .bind(document)
            .bind(i64::from(member.entity))
            .bind(i64::from(member.span))
            .bind(member.membership == MembershipKind::Nonidentical)
            .bind(&member.referent)
            .execute(&mut *connection)
            .await
            .map_err(format_error)?;
        }
        for relation in &relations.edges {
            let (target, span, kind) = match &relation.target {
                RelationTarget::Span { sentence, span } => (
                    Some(sentence.as_str()),
                    Some(i64::from(*span)),
                    Some(relation.layer.span_kind()),
                ),
                _ => (None, None, None),
            };
            sqlx::query(
                "INSERT INTO document_relations(source,target_sent_id,target_span,target_kind,edge)
                 VALUES(?,?,?,?,?)",
            )
            .bind(sentence)
            .bind(target)
            .bind(span)
            .bind(kind)
            .bind(serde_json::to_string(relation).map_err(format_error)?)
            .execute(&mut *connection)
            .await
            .map_err(format_error)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct RelationWriter {
    initialized: bool,
}

impl RelationWriter {
    pub(super) async fn push(
        &mut self,
        connection: &mut SqliteConnection,
        location: &SentenceLocation,
        record: &RelationRecord,
    ) -> Result<(), CorpusError> {
        if !self.initialized {
            sqlx::raw_sql(SCHEMA)
                .execute(&mut *connection)
                .await
                .map_err(format_error)?;
            self.initialized = true;
        }
        record.insert(connection, location).await
    }

    pub(super) async fn finish(
        &self,
        connection: &mut SqliteConnection,
    ) -> Result<(), CorpusError> {
        if !self.initialized {
            return Ok(());
        }
        sqlx::query(
            "UPDATE document_relations AS r SET target = (
               SELECT t.sentence FROM relation_sentences s
               JOIN relation_sentences t ON t.document=s.document AND t.sent_id=r.target_sent_id
               WHERE s.sentence=r.source
                 AND json_extract(t.spans, '$[' || r.target_span || '].kind')=r.target_kind
             ) WHERE r.target_sent_id IS NOT NULL",
        )
        .execute(&mut *connection)
        .await
        .map_err(format_error)?;
        let missing = sqlx::query(
            "SELECT source, target_sent_id, target_span FROM document_relations
             WHERE target_sent_id IS NOT NULL AND target IS NULL ORDER BY id LIMIT 1",
        )
        .fetch_optional(&mut *connection)
        .await
        .map_err(format_error)?;
        if let Some(row) = missing {
            let source: i64 = row.try_get("source").map_err(format_error)?;
            let target: String = row.try_get("target_sent_id").map_err(format_error)?;
            let span: i64 = row.try_get("target_span").map_err(format_error)?;
            return Err(format_error(format!(
                "unresolved relation from sentence {source} to {target:?} span {span}"
            )));
        }
        Ok(())
    }
}

async fn has_table(pool: &SqlitePool, table: &str) -> Result<bool, CorpusError> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
    )
    .bind(table)
    .fetch_one(pool)
    .await
    .map_err(format_error)
}

pub(super) async fn observation(
    pool: &SqlitePool,
    sentence: u64,
) -> Result<Option<Vec<RelationLayer>>, CorpusError> {
    if !has_table(pool, "document_relations").await? {
        return Ok(None);
    }
    let observed =
        sqlx::query_scalar::<_, String>("SELECT observed FROM relation_sentences WHERE sentence=?")
            .bind(index(sentence)?)
            .fetch_optional(pool)
            .await
            .map_err(format_error)?;
    observed
        .map(|layers| serde_json::from_str(&layers).map_err(format_error))
        .transpose()
}

pub(super) async fn outgoing(
    pool: &SqlitePool,
    sentence: u64,
) -> Result<Option<SentenceRelations>, CorpusError> {
    use futures::TryStreamExt;
    use lingrep_core::corpus::document_relations::MAX_RELATION_COMMENT_BYTES;

    let Some(observed) = observation(pool, sentence).await? else {
        return Ok(None);
    };
    let mut rows = sqlx::query_scalar::<_, String>(
        "SELECT edge FROM document_relations WHERE source=? ORDER BY id",
    )
    .bind(index(sentence)?)
    .fetch(pool);
    let mut edges = Vec::new();
    let mut bytes = 0usize;
    while let Some(row) = rows.try_next().await.map_err(format_error)? {
        bytes = bytes.saturating_add(row.len());
        if bytes > MAX_RELATION_COMMENT_BYTES {
            return Err(format_error(
                "outgoing relations exceed the CoNLL-U comment limit",
            ));
        }
        edges.push(serde_json::from_str(&row).map_err(format_error)?);
    }
    drop(rows);
    let mut relations = SentenceRelations::new(observed, edges);
    if has_table(pool, "entity_memberships").await? {
        let mut members = sqlx::query(
            "SELECT entity,span,nonidentical,referent FROM entity_memberships
             WHERE sentence=? ORDER BY span,entity",
        )
        .bind(index(sentence)?)
        .fetch(pool);
        while let Some(row) = members.try_next().await.map_err(format_error)? {
            let referent: Option<String> = row.try_get("referent").map_err(format_error)?;
            bytes = bytes.saturating_add(32 + referent.as_ref().map_or(0, String::len));
            if bytes > MAX_RELATION_COMMENT_BYTES {
                return Err(format_error(
                    "entity memberships exceed the CoNLL-U comment limit",
                ));
            }
            relations.entities.push(EntityMembership {
                entity: u32::try_from(row.get::<i64, _>("entity")).map_err(format_error)?,
                span: u32::try_from(row.get::<i64, _>("span")).map_err(format_error)?,
                membership: membership_kind(row.try_get("nonidentical").map_err(format_error)?),
                referent,
            });
        }
    }
    Ok(Some(relations))
}

pub(super) async fn adjacent(
    pool: &SqlitePool,
    sentence: u64,
    limit: usize,
) -> Result<Vec<StoredRelation>, CorpusError> {
    if !has_table(pool, "document_relations").await? {
        return Ok(Vec::new());
    }
    let sentence = index(sentence)?;
    let row_limit = index(limit as u64)?
        .checked_add(1)
        .ok_or_else(|| format_error("relation row limit overflow"))?;
    let rows = sqlx::query(
        "SELECT id,source,target,edge FROM document_relations WHERE source=? OR target=?
         ORDER BY id LIMIT ?",
    )
    .bind(sentence)
    .bind(sentence)
    .bind(row_limit)
    .fetch_all(pool)
    .await
    .map_err(format_error)?;
    if rows.len() > limit {
        return Err(format_error(
            "sentence relation count exceeds its query limit",
        ));
    }
    rows.iter()
        .map(|row| {
            let id: i64 = row.try_get("id").map_err(format_error)?;
            let source: i64 = row.try_get("source").map_err(format_error)?;
            let target: Option<i64> = row.try_get("target").map_err(format_error)?;
            let edge: &str = row.try_get("edge").map_err(format_error)?;
            Ok(StoredRelation {
                edge_ordinal: u64::try_from(id).map_err(format_error)?,
                source_sentence: u64::try_from(source).map_err(format_error)?,
                target_sentence: target
                    .map(u64::try_from)
                    .transpose()
                    .map_err(format_error)?,
                annotation: serde_json::from_str(edge).map_err(format_error)?,
            })
        })
        .collect()
}

pub(super) async fn entity_peers(
    pool: &SqlitePool,
    sentence: u64,
    limit: usize,
) -> Result<Vec<EntityPeer>, CorpusError> {
    if !has_table(pool, "entity_memberships").await? {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        "SELECT DISTINCT anchor.span AS anchor, peer.sentence, peer.span,
                anchor.nonidentical OR peer.nonidentical AS nonidentical
         FROM entity_memberships AS anchor
         JOIN entity_memberships AS peer
           ON peer.document=anchor.document AND peer.entity=anchor.entity
         WHERE anchor.sentence=?
           AND (peer.sentence<>anchor.sentence OR peer.span<>anchor.span)
         LIMIT ?",
    )
    .bind(index(sentence)?)
    .bind(index(limit.saturating_add(1) as u64)?)
    .fetch_all(pool)
    .await
    .map_err(format_error)?;
    if rows.len() > limit {
        return Err(format_error(
            "sentence entity peer count exceeds its query limit",
        ));
    }
    rows.iter()
        .map(|row| {
            Ok(EntityPeer {
                anchor_span: u32::try_from(row.get::<i64, _>("anchor")).map_err(format_error)?,
                sentence: u64::try_from(row.get::<i64, _>("sentence")).map_err(format_error)?,
                span: u32::try_from(row.get::<i64, _>("span")).map_err(format_error)?,
                membership: membership_kind(row.try_get("nonidentical").map_err(format_error)?),
            })
        })
        .collect()
}

fn membership_kind(nonidentical: bool) -> MembershipKind {
    if nonidentical {
        MembershipKind::Nonidentical
    } else {
        MembershipKind::Identity
    }
}

fn index(value: u64) -> Result<i64, CorpusError> {
    i64::try_from(value).map_err(format_error)
}

fn format_error(error: impl std::fmt::Display) -> CorpusError {
    CorpusError::InvalidFormat {
        component: COMPONENT,
        message: error.to_string(),
    }
}
