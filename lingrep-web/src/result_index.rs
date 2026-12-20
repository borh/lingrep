pub(crate) mod stylometry;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::ops::Range;
use std::sync::Arc;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Connection, QueryBuilder, Row, Sqlite, SqliteConnection, SqlitePool};
use tempfile::TempDir;

use crate::coordinator::IndexReservation;
use crate::snapshot::{MatchRef, PatternDescriptor, PatternKey};
#[cfg(test)]
use lingrep_core::spill::TempBudget;
use lingrep_core::spill::TempReservation;
use lingrep_core::token_match::AttributeKey;

pub(crate) const DISK_BUDGET: u64 = 128 * 1024 * 1024;
pub(crate) const DEFAULT_STORAGE_MIB: u32 = 8192;
pub(crate) const SERVER_DISK_BUDGET: u64 = DEFAULT_STORAGE_MIB as u64 * 1024 * 1024;
const RECORD_BYTES: usize = 1024 * 1024;
const BUFFER_BYTES: usize = 4 * 1024 * 1024;
const BUFFER_ROWS: usize = 256;
const SORT_BATCH_ROWS: usize = 64;
const PAGE_BYTES: u64 = 4096;

#[derive(Debug, thiserror::Error)]
pub enum ResultIndexError {
    #[error(
        "The server could not store all matches. Counts are partial. Retry after other searches or exports finish, or ask the server operator to check disk space and --result-storage-mib."
    )]
    BudgetExceeded,
    #[error("The server's result storage is full. Try again after other runs or exports finish.")]
    ServerBudgetExceeded,
    #[error("The complete results could not be stored or read: {0}")]
    Storage(String),
    #[error("The result position is invalid.")]
    InvalidPosition,
}

async fn set_page_limit(
    connection: &mut SqliteConnection,
    reservation: &TempReservation,
) -> Result<(), sqlx::Error> {
    let mut limit = QueryBuilder::<Sqlite>::new("PRAGMA max_page_count = ");
    limit.push((reservation.held_bytes() / PAGE_BYTES).to_string());
    limit.build().execute(connection).await?;
    Ok(())
}

async fn make_room(
    connection: &mut SqliteConnection,
    reservation: &mut IndexReservation,
    additional: u64,
) -> Result<(), sqlx::Error> {
    let pages: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(&mut *connection)
        .await?;
    let needed = pages as u64 * PAGE_BYTES + additional;
    let held = reservation.space.held_bytes();
    if needed > held {
        reservation.grow_to(needed).await;
        if reservation.space.held_bytes() > held {
            set_page_limit(connection, &reservation.space).await?;
        }
    }
    Ok(())
}

fn retain_database_bytes(
    reservation: &mut TempReservation,
    path: &std::path::Path,
) -> Result<(), ResultIndexError> {
    let bytes = path
        .metadata()
        .map_err(|error| ResultIndexError::Storage(error.to_string()))?
        .len();
    if bytes > reservation.held_bytes() {
        return Err(ResultIndexError::BudgetExceeded);
    }
    reservation.shrink_to(bytes);
    Ok(())
}

fn database(error: sqlx::Error) -> ResultIndexError {
    if error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .is_some_and(|code| code == "13")
    {
        ResultIndexError::BudgetExceeded
    } else {
        ResultIndexError::Storage(error.to_string())
    }
}

fn integer(value: u64) -> Result<i64, ResultIndexError> {
    i64::try_from(value).map_err(|_| ResultIndexError::InvalidPosition)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultOccurrence {
    pub definition: Option<String>,
    pub sequence: u64,
    pub pattern_ordinal: u64,
    pub document_ordinal: u64,
    pub reference: MatchRef,
    pub document_sentence_ordinal: u64,
    pub source_name: Arc<str>,
    pub source_metadata: Option<Arc<serde_json::Map<String, serde_json::Value>>>,
    pub char_span: Option<Range<u32>>,
    pub capture_char_spans: Box<[Option<Range<u32>>]>,
    pub unit: Option<String>,
    pub key: Option<Vec<lingrep_core::fsm::ProjectedKeyField>>,
    pub lexical_key: Option<Vec<lingrep_core::fsm::LexicalProjectedKeyField>>,
    pub tags: Vec<(compact_str::CompactString, String)>,
}
impl ResultOccurrence {
    pub(crate) fn from_reference(document: u64, reference: MatchRef) -> Self {
        Self {
            definition: None,
            sequence: 0,
            pattern_ordinal: 0,
            document_ordinal: document,
            reference,
            document_sentence_ordinal: 0,
            source_name: Arc::from(""),
            source_metadata: None,
            char_span: None,
            capture_char_spans: Box::default(),
            unit: None,
            key: None,
            lexical_key: None,
            tags: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WorkOrder {
    Density,
    Count,
    Corpus,
}

pub(crate) struct RankedWork {
    pub document: u64,
    pub matches: u64,
    pub tokens: u64,
    pub rows: Vec<ResultOccurrence>,
}

#[derive(Debug)]
pub struct ResultPage {
    pub rows: Vec<ResultOccurrence>,
    pub matches_total: u64,
    pub start: u64,
    pub previous: Option<i64>,
    pub next: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultDocument {
    pub ordinal: u64,
    pub first_sequence: u64,
    pub first_sentence: u64,
    pub matches: u64,
}

#[derive(Debug)]
pub struct DocumentPage {
    pub documents: Vec<ResultDocument>,
    pub total: u64,
}

#[derive(Debug)]
pub struct ResultIndex {
    groups: crate::section_tally::DocumentGroups,
    pool: SqlitePool,
    pub(crate) workbench: tokio::sync::Mutex<Option<WorkbenchRanking>>,
    pub(crate) sorted: tokio::sync::Mutex<VecDeque<SortedIndex>>,
    directory: TempDir,
    _reservation: TempReservation,
    publication_attributes: Arc<[AttributeKey]>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WorkbenchOrder {
    Match,
    Left,
    Right,
    Section,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(default)]
pub(crate) struct WorkbenchQuery {
    pub download: bool,
    pub page: Option<usize>,
    pub size: usize,
    pub q: String,
    pub surface: Option<usize>,
    pub section: Option<String>,
    pub chained: Option<bool>,
    pub sort: Option<WorkbenchOrder>,
    pub descending: bool,
}

pub(crate) type WorkbenchRanking =
    Arc<tokio::sync::Mutex<SortedIndex<(PatternKey, WorkbenchQuery)>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConcordanceOrder {
    Original,
    Left,
    #[serde(rename = "match")]
    Matched,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SortScope {
    pub filter: String,
    pub pattern: PatternKey,
    pub document: Option<u64>,
    pub order: ConcordanceOrder,
}

#[derive(Debug)]
pub(crate) struct SortedIndex<S = SortScope> {
    connection: SqliteConnection,
    directory: TempDir,
    reservation: IndexReservation,
    pub scope: S,
    pub(crate) total: u64,
}

impl<S> SortedIndex<S> {
    pub(crate) async fn open(
        scope: S,
        reservation: IndexReservation,
    ) -> Result<Self, ResultIndexError> {
        let directory = ResultIndex::private_directory()?;
        let options = SqliteConnectOptions::new()
            .filename(directory.path().join("sort.sqlite3"))
            .create_if_missing(true)
            .page_size(PAGE_BYTES as u32)
            .journal_mode(SqliteJournalMode::Off)
            .synchronous(SqliteSynchronous::Off)
            .pragma("cache_size", "-2048")
            .pragma("temp_store", "FILE");
        let mut connection = SqliteConnection::connect_with(&options)
            .await
            .map_err(database)?;
        set_page_limit(&mut connection, &reservation.space)
            .await
            .map_err(database)?;
        sqlx::raw_sql(
            "CREATE TABLE keys (key BLOB NOT NULL, sequence INTEGER NOT NULL, PRIMARY KEY (key, sequence)) WITHOUT ROWID;
             CREATE TABLE ranks (rank INTEGER PRIMARY KEY, sequence INTEGER NOT NULL);
             BEGIN IMMEDIATE;",
        )
        .execute(&mut connection)
        .await
        .map_err(database)?;
        Ok(Self {
            connection,
            directory,
            reservation,
            scope,
            total: 0,
        })
    }

    pub(crate) async fn append(&mut self, rows: &[(u64, Vec<u8>)]) -> Result<(), ResultIndexError> {
        let bytes = rows
            .iter()
            .map(|(_, key)| key.len() as u64 + 32)
            .sum::<u64>();
        make_room(&mut self.connection, &mut self.reservation, bytes * 2)
            .await
            .map_err(database)?;
        let mut query = QueryBuilder::<Sqlite>::new("INSERT INTO keys (key, sequence) ");
        query.push_values(rows, |mut values, (sequence, key)| {
            values.push_bind(key).push_bind(*sequence as i64);
        });
        query
            .build()
            .persistent(false)
            .execute(&mut self.connection)
            .await
            .map_err(database)?;
        self.total += rows.len() as u64;
        Ok(())
    }

    pub(crate) async fn finish(&mut self) -> Result<(), ResultIndexError> {
        make_room(&mut self.connection, &mut self.reservation, self.total * 24)
            .await
            .map_err(database)?;
        sqlx::raw_sql(
            "INSERT INTO ranks (sequence) SELECT sequence FROM keys ORDER BY key, sequence;
             DROP TABLE keys;
             COMMIT;",
        )
        .execute(&mut self.connection)
        .await
        .map_err(database)?;
        retain_database_bytes(
            &mut self.reservation.space,
            &self.directory.path().join("sort.sqlite3"),
        )
    }

    pub(crate) async fn page(
        &mut self,
        index: &ResultIndex,
        requested: u64,
        limit: usize,
    ) -> Result<ResultPage, ResultIndexError> {
        let step = limit as u64;
        let start = if requested < self.total {
            requested
        } else {
            self.total.saturating_sub(1) / step * step
        };
        let sequences = sqlx::query_scalar::<_, i64>(
            "SELECT sequence FROM ranks WHERE rank > ? ORDER BY rank LIMIT ?",
        )
        .bind(integer(start)?)
        .bind(integer(step)?)
        .fetch_all(&mut self.connection)
        .await
        .map_err(database)?;
        let mut rows = Vec::new();
        if !sequences.is_empty() {
            let mut query = QueryBuilder::<Sqlite>::new(
                "SELECT payload, source FROM occurrences WHERE sequence IN (",
            );
            let mut variables = query.separated(", ");
            for sequence in &sequences {
                variables.push_bind(sequence);
            }
            variables.push_unseparated(")");
            let mut by_sequence = query
                .build()
                .persistent(false)
                .fetch_all(&index.pool)
                .await
                .map_err(database)?
                .into_iter()
                .map(|row| occurrence(row).map(|row| (row.sequence as i64, row)))
                .collect::<Result<HashMap<_, _>, _>>()?;
            for sequence in sequences {
                rows.push(
                    by_sequence
                        .remove(&sequence)
                        .ok_or(ResultIndexError::InvalidPosition)?,
                );
            }
        }
        Ok(ResultPage {
            matches_total: self.total,
            start,
            previous: (start > 0).then(|| start.saturating_sub(step) as i64),
            next: (start + step < self.total).then_some(start + step),
            rows,
        })
    }
}

impl PartialEq for ResultIndex {
    fn eq(&self, other: &Self) -> bool {
        self.directory.path() == other.directory.path()
    }
}
impl Eq for ResultIndex {}

impl ResultIndex {
    pub(crate) async fn document_groups(
        &self,
        provenance: &lingrep_corpus::ProvenanceView,
        snapshot: &crate::snapshot::CompletedSnapshot,
        field: &str,
    ) -> Result<Arc<crate::section_tally::SectionAvailability>, &'static str> {
        use futures::TryStreamExt;
        // Scan in publication order to join hits to document ranges without sorting.
        let hits = sqlx::query_as::<_, (i64, i64)>(
            "SELECT sentence, pattern FROM matches ORDER BY sequence",
        )
        .fetch(&self.pool)
        .map_err(|_| "match index");
        self.groups
            .for_field(hits, provenance, snapshot, field)
            .await
    }

    pub fn publication_attributes(&self) -> &[AttributeKey] {
        &self.publication_attributes
    }

    pub(crate) async fn scan_batch(
        &self,
        pattern: PatternKey,
        document: Option<u64>,
        after: i64,
    ) -> Result<Vec<ResultOccurrence>, ResultIndexError> {
        self.scan_after(pattern, document, after, SORT_BATCH_ROWS)
            .await
    }

    pub(crate) async fn at_rank(
        &self,
        pattern: PatternKey,
        start: u64,
        limit: usize,
    ) -> Result<Vec<ResultOccurrence>, ResultIndexError> {
        sqlx::query(
            "SELECT payload, source FROM occurrences WHERE pattern = ? ORDER BY sequence LIMIT ? OFFSET ?",
        )
        .bind(pattern.index() as i64)
        .bind(integer(limit as u64)?)
        .bind(integer(start)?)
        .fetch_all(&self.pool)
        .await
        .map_err(database)?
        .into_iter()
        .map(occurrence)
        .collect()
    }

    pub(crate) async fn scan_after(
        &self,
        pattern: PatternKey,
        document: Option<u64>,
        after: i64,
        limit: usize,
    ) -> Result<Vec<ResultOccurrence>, ResultIndexError> {
        let mut query = QueryBuilder::new("SELECT payload, source FROM occurrences WHERE ");
        self::scope(&mut query, pattern, document)?;
        query
            .push(" AND sequence > ")
            .push_bind(after)
            .push(" ORDER BY sequence LIMIT ")
            .push_bind(integer(limit as u64)?);
        query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(database)?
            .into_iter()
            .map(occurrence)
            .collect()
    }

    /// Returns occurrences after the exclusive global sequence; -1 starts at the beginning.
    pub async fn page(
        &self,
        pattern: PatternKey,
        document: Option<u64>,
        after: i64,
        limit: usize,
    ) -> Result<ResultPage, ResultIndexError> {
        self.page_with_pattern_total(pattern, document, after, limit, None)
            .await
    }

    pub(crate) async fn completed_page(
        &self,
        pattern: &PatternDescriptor,
        document: Option<u64>,
        after: i64,
        limit: usize,
    ) -> Result<ResultPage, ResultIndexError> {
        self.page_with_pattern_total(
            pattern.key,
            document,
            after,
            limit,
            Some(pattern.exact_total),
        )
        .await
    }

    async fn page_with_pattern_total(
        &self,
        pattern: PatternKey,
        document: Option<u64>,
        after: i64,
        limit: usize,
        pattern_total: Option<u64>,
    ) -> Result<ResultPage, ResultIndexError> {
        if after < -1 {
            return Err(ResultIndexError::InvalidPosition);
        }
        let matches_total = match (document, pattern_total) {
            (None, Some(total)) => total,
            _ => self.count(pattern, document).await?,
        };
        let limit = limit
            .max(1)
            .min(usize::try_from(matches_total).unwrap_or(usize::MAX));
        let start = if after == -1 || matches_total == 0 {
            0
        } else {
            let mut query = QueryBuilder::new("SELECT COUNT(*) FROM matches WHERE ");
            scope(&mut query, pattern, document)?;
            query.push(" AND sequence <= ").push_bind(after);
            query
                .build_query_scalar::<i64>()
                .fetch_one(&self.pool)
                .await
                .map_err(database)? as u64
        };
        let rows = if start == matches_total {
            Vec::new()
        } else {
            self.scan_after(pattern, document, after, limit).await?
        };
        let next = if start + (rows.len() as u64) < matches_total {
            rows.last().map(|row| row.sequence)
        } else {
            None
        };
        let previous = if start == 0 {
            None
        } else if start <= limit as u64 {
            Some(-1)
        } else {
            let mut query = QueryBuilder::new("SELECT sequence FROM matches WHERE ");
            scope(&mut query, pattern, document)?;
            query
                .push(" AND sequence <= ")
                .push_bind(after)
                .push(" ORDER BY sequence DESC LIMIT 1 OFFSET ")
                .push_bind(limit as i64);
            Some(
                query
                    .build_query_scalar::<i64>()
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(database)?
                    .unwrap_or(-1),
            )
        };
        Ok(ResultPage {
            rows,
            matches_total,
            start,
            previous,
            next,
        })
    }

    /// The occurrences of `pattern` in corpus sentence `sentence`, in sequence order.
    pub async fn sentence_occurrences(
        &self,
        pattern: PatternKey,
        sentence: u64,
    ) -> Result<Vec<ResultOccurrence>, ResultIndexError> {
        let mut query = QueryBuilder::new("SELECT payload, source FROM occurrences WHERE ");
        scope(&mut query, pattern, None)?;
        query
            .push(" AND sentence = ")
            .push_bind(integer(sentence)?)
            .push(" ORDER BY sequence");
        query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(database)?
            .into_iter()
            .map(occurrence)
            .collect()
    }

    pub async fn count(
        &self,
        pattern: PatternKey,
        document: Option<u64>,
    ) -> Result<u64, ResultIndexError> {
        if let Some(document) = document {
            return Ok(self
                .document_entry(pattern, document)
                .await?
                .map_or(0, |row| row.matches));
        }
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM matches WHERE pattern = ?")
            .bind(pattern.index() as i64)
            .fetch_one(&self.pool)
            .await
            .map_err(database)?;
        Ok(count as u64)
    }

    pub async fn reference(
        &self,
        sequence: u64,
    ) -> Result<Option<ResultOccurrence>, ResultIndexError> {
        sqlx::query("SELECT payload, source FROM occurrences WHERE sequence = ?")
            .bind(integer(sequence)?)
            .fetch_optional(&self.pool)
            .await
            .map_err(database)?
            .map(occurrence)
            .transpose()
    }

    /// Documents are ordered by their first occurrence; `first_sentence` is the first matching sentence, not the document's start.
    pub async fn documents(
        &self,
        pattern: PatternKey,
        offset: u64,
        limit: usize,
    ) -> Result<DocumentPage, ResultIndexError> {
        Ok(DocumentPage {
            total: self.document_count(pattern).await?,
            documents: self.documents_at(pattern, offset, limit).await?,
        })
    }

    pub(crate) async fn ranked_works(
        &self,
        pattern: PatternKey,
        order: WorkOrder,
        start: u64,
        limit: usize,
        per_work: Option<usize>,
    ) -> Result<Vec<RankedWork>, ResultIndexError> {
        let end = start.saturating_add(limit as u64);
        let mut connection = self.pool.acquire().await.map_err(database)?;
        let docs = sqlx::query_as::<_, (i64, i64, i64, i64)>(
            "WITH works AS (
                SELECT document, matches, tokens, first_sequence,
                    CASE WHEN ?4 THEN 1 ELSE matches END AS units,
                    CASE WHEN ?5 THEN 1.0 * matches / tokens WHEN ?6 THEN matches END AS score
                FROM documents JOIN lengths USING(document) WHERE pattern = ?1
            ), ranked AS (
                SELECT *, sum(units) OVER (ORDER BY score DESC, first_sequence) - units AS prior FROM works
            ) SELECT document, matches, tokens, prior FROM ranked
              WHERE prior < ?2 AND prior + units > ?3 ORDER BY prior")
            .bind(pattern.index() as i64)
            .bind(integer(end)?)
            .bind(integer(start)?)
            .bind(per_work.is_some())
            .bind(matches!(order, WorkOrder::Density))
            .bind(matches!(order, WorkOrder::Count))
            .fetch_all(&mut *connection)
            .await
            .map_err(database)?;
        let mut works = Vec::with_capacity(docs.len());
        for (document, matches, tokens, prior) in docs {
            let skip = start.saturating_sub(prior as u64);
            let take = per_work.map_or(end - prior as u64 - skip, |n| n as u64);
            let rows = sqlx::query("SELECT payload, source FROM occurrences WHERE pattern=? AND document=? ORDER BY sequence LIMIT ? OFFSET ?")
                .bind(pattern.index() as i64).bind(document).bind(integer(take)?).bind(integer(skip)?)
                .fetch_all(&mut *connection).await.map_err(database)?
                .into_iter().map(occurrence).collect::<Result<_,_>>()?;
            works.push(RankedWork {
                document: document as u64,
                matches: matches as u64,
                tokens: tokens as u64,
                rows,
            });
        }
        Ok(works)
    }

    pub(crate) async fn documents_at(
        &self,
        pattern: PatternKey,
        offset: u64,
        limit: usize,
    ) -> Result<Vec<ResultDocument>, ResultIndexError> {
        let rows = sqlx::query("SELECT document, first_sequence, first_sentence, matches FROM documents WHERE pattern = ? ORDER BY first_sequence LIMIT ? OFFSET ?").bind(pattern.index() as i64).bind(limit.clamp(1, 100) as i64).bind(integer(offset)?).fetch_all(&self.pool).await.map_err(database)?;
        Ok(rows.into_iter().map(result_document).collect())
    }

    /// Returns up to 100 documents after the exclusive first-occurrence sequence.
    pub(crate) async fn document_batch(
        &self,
        pattern: PatternKey,
        after: Option<u64>,
    ) -> Result<Vec<ResultDocument>, ResultIndexError> {
        let rows = sqlx::query(
            "SELECT document, first_sequence, first_sentence, matches FROM documents WHERE pattern = ? AND first_sequence > ? ORDER BY first_sequence LIMIT ?",
        )
        .bind(pattern.index() as i64)
        .bind(after.map_or(Ok(-1), integer)?)
        .bind(100_i64)
        .fetch_all(&self.pool)
        .await
        .map_err(database)?;
        Ok(rows.into_iter().map(result_document).collect())
    }

    pub async fn document_count(&self, pattern: PatternKey) -> Result<u64, ResultIndexError> {
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM documents WHERE pattern = ?")
            .bind(pattern.index() as i64)
            .fetch_one(&self.pool)
            .await
            .map_err(database)?;
        Ok(total as u64)
    }

    pub async fn document_entry(
        &self,
        pattern: PatternKey,
        document: u64,
    ) -> Result<Option<ResultDocument>, ResultIndexError> {
        let row = sqlx::query(
            "SELECT document, first_sequence, first_sentence, matches FROM documents WHERE pattern = ? AND document = ?",
        )
        .bind(pattern.index() as i64)
        .bind(integer(document)?)
        .fetch_optional(&self.pool)
        .await
        .map_err(database)?;
        Ok(row.map(result_document))
    }

    pub(crate) async fn adjacent_documents(
        &self,
        pattern: PatternKey,
        document: u64,
    ) -> Result<(Option<u64>, Option<u64>), ResultIndexError> {
        let (previous, next) = sqlx::query_as::<_, (Option<i64>, Option<i64>)>(
            "SELECT \
                (SELECT document FROM documents WHERE pattern = ?1 AND first_sequence < d.first_sequence ORDER BY first_sequence DESC LIMIT 1), \
                (SELECT document FROM documents WHERE pattern = ?1 AND first_sequence > d.first_sequence ORDER BY first_sequence ASC LIMIT 1) \
             FROM documents AS d WHERE d.pattern = ?1 AND d.document = ?2",
        )
        .bind(pattern.index() as i64)
        .bind(integer(document)?)
        .fetch_optional(&self.pool)
        .await
        .map_err(database)?
        .unwrap_or_default();
        Ok((previous.map(|v| v as u64), next.map(|v| v as u64)))
    }

    /// Returns `(position, previous_document, next_document)` in `first_sequence` order
    /// for a document of `pattern` with the given `first_sequence`.
    pub async fn document_neighbors(
        &self,
        pattern: PatternKey,
        first_sequence: u64,
    ) -> Result<(u64, Option<u64>, Option<u64>), ResultIndexError> {
        let row = sqlx::query(
            "SELECT \
                (SELECT COUNT(*) FROM documents WHERE pattern = ?1 AND first_sequence < ?2) AS position, \
                (SELECT document FROM documents WHERE pattern = ?1 AND first_sequence < ?2 ORDER BY first_sequence DESC LIMIT 1) AS previous, \
                (SELECT document FROM documents WHERE pattern = ?1 AND first_sequence > ?2 ORDER BY first_sequence ASC LIMIT 1) AS next",
        )
        .bind(pattern.index() as i64)
        .bind(integer(first_sequence)?)
        .fetch_one(&self.pool)
        .await
        .map_err(database)?;
        let position = row.get::<i64, _>("position") as u64;
        let previous = row.get::<Option<i64>, _>("previous").map(|v| v as u64);
        let next = row.get::<Option<i64>, _>("next").map(|v| v as u64);
        Ok((position, previous, next))
    }

    /// Returns exact per-document match counts for `pattern` across `documents`,
    /// omitting documents with no matches.
    pub async fn document_matches(
        &self,
        pattern: PatternKey,
        documents: &[u64],
    ) -> Result<HashMap<u64, u64>, ResultIndexError> {
        if documents.is_empty() {
            return Ok(HashMap::new());
        }
        let mut query =
            QueryBuilder::<Sqlite>::new("SELECT document, matches FROM documents WHERE pattern = ");
        query.push_bind(pattern.index() as i64);
        query.push(" AND document IN (");
        let mut separated = query.separated(", ");
        for &doc in documents {
            separated.push_bind(integer(doc)?);
        }
        separated.push_unseparated(")");
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(database)?;
        let mut counts = HashMap::with_capacity(rows.len());
        for row in rows {
            counts.insert(
                row.get::<i64, _>("document") as u64,
                row.get::<i64, _>("matches") as u64,
            );
        }
        Ok(counts)
    }

    /// Returns at most 256 complete references after the exclusive global sequence.
    pub async fn export_page(
        &self,
        after: i64,
        limit: usize,
    ) -> Result<Vec<ResultOccurrence>, ResultIndexError> {
        if after < -1 {
            return Err(ResultIndexError::InvalidPosition);
        }
        sqlx::query(
            "SELECT payload, source FROM occurrences WHERE sequence > ? ORDER BY sequence LIMIT ?",
        )
        .bind(after)
        .bind(limit.clamp(1, 256) as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(database)?
        .into_iter()
        .map(occurrence)
        .collect()
    }
}

fn scope(
    query: &mut QueryBuilder<Sqlite>,
    pattern: PatternKey,
    document: Option<u64>,
) -> Result<(), ResultIndexError> {
    query.push("pattern = ").push_bind(pattern.index() as i64);
    if let Some(document) = document {
        query.push(" AND document = ").push_bind(integer(document)?);
    }
    Ok(())
}

fn result_document(row: sqlx::sqlite::SqliteRow) -> ResultDocument {
    ResultDocument {
        ordinal: row.get::<i64, _>("document") as u64,
        first_sequence: row.get::<i64, _>("first_sequence") as u64,
        first_sentence: row.get::<i64, _>("first_sentence") as u64,
        matches: row.get::<i64, _>("matches") as u64,
    }
}

fn occurrence(row: sqlx::sqlite::SqliteRow) -> Result<ResultOccurrence, ResultIndexError> {
    let invalid = |error: rmp_serde::decode::Error| ResultIndexError::Storage(error.to_string());
    let mut hit: ResultOccurrence =
        rmp_serde::from_slice(row.get::<&[u8], _>("payload")).map_err(invalid)?;
    (hit.source_name, hit.source_metadata) =
        rmp_serde::from_slice(row.get::<&[u8], _>("source")).map_err(invalid)?;
    Ok(hit)
}

#[derive(Debug)]
struct BufferedRow {
    sequence: i64,
    document: i64,
    sentence: i64,
    pattern: i64,
    source_id: i64,
    payload: Vec<u8>,
}

type Source = (
    Arc<str>,
    Option<Arc<serde_json::Map<String, serde_json::Value>>>,
);

#[derive(Debug)]
pub(crate) struct ResultIndexWriter {
    connection: SqliteConnection,
    directory: TempDir,
    reservation: IndexReservation,
    runtime: tokio::runtime::Handle,
    sequence: u64,
    buffered: Vec<BufferedRow>,
    last_source: Option<(i64, Source)>,
    sources: Vec<(i64, Vec<u8>)>,
    lengths: Vec<(i64, i64)>,
    buffered_bytes: usize,
    publication_attributes: Arc<[AttributeKey]>,
}

impl ResultIndexWriter {
    pub(crate) fn open(
        publication_attributes: Arc<[AttributeKey]>,
        reservation: IndexReservation,
    ) -> Result<Self, ResultIndexError> {
        let runtime = tokio::runtime::Handle::current();
        let directory = ResultIndex::private_directory()?;
        let options = SqliteConnectOptions::new()
            .filename(directory.path().join("results.sqlite3"))
            .create_if_missing(true)
            .page_size(PAGE_BYTES as u32)
            .journal_mode(SqliteJournalMode::Off)
            .synchronous(SqliteSynchronous::Off)
            .pragma("cache_size", "-2048")
            .pragma("temp_store", "FILE");
        let mut connection = runtime
            .block_on(SqliteConnection::connect_with(&options))
            .map_err(database)?;
        runtime.block_on(async {
            set_page_limit(&mut connection, &reservation.space).await?;
            sqlx::raw_sql("CREATE TABLE sources (source_id INTEGER PRIMARY KEY, source BLOB NOT NULL);
                CREATE TABLE matches (sequence INTEGER PRIMARY KEY, pattern INTEGER NOT NULL, document INTEGER NOT NULL, sentence INTEGER NOT NULL, source_id INTEGER NOT NULL, payload BLOB NOT NULL);
                CREATE VIEW occurrences AS SELECT matches.*, source FROM matches JOIN sources USING(source_id);
                CREATE INDEX match_pattern_order ON matches(pattern, sequence); CREATE INDEX match_document_order ON matches(pattern, document, sequence); CREATE TABLE documents (pattern INTEGER NOT NULL, document INTEGER NOT NULL, first_sequence INTEGER NOT NULL, first_sentence INTEGER NOT NULL, matches INTEGER NOT NULL, PRIMARY KEY(pattern, document)) WITHOUT ROWID; CREATE INDEX document_order ON documents(pattern, first_sequence); CREATE TABLE lengths (document INTEGER PRIMARY KEY, tokens INTEGER NOT NULL); BEGIN IMMEDIATE;").execute(&mut connection).await
        }).map_err(database)?;
        Ok(Self {
            connection,
            directory,
            reservation,
            runtime,
            sequence: 0,
            buffered: Vec::with_capacity(BUFFER_ROWS),
            last_source: None,
            sources: Vec::new(),
            lengths: Vec::new(),
            buffered_bytes: 0,
            publication_attributes,
        })
    }

    #[cfg(test)]
    pub(crate) fn new(
        publication_attributes: Arc<[AttributeKey]>,
        budget: &Arc<TempBudget>,
    ) -> Result<Self, ResultIndexError> {
        Self::open(
            publication_attributes,
            budget
                .try_reserve(DISK_BUDGET)
                .map_err(|_| ResultIndexError::ServerBudgetExceeded)?
                .into(),
        )
    }

    #[cfg(test)]
    fn append(&mut self, document: u64, reference: &MatchRef) -> Result<u64, ResultIndexError> {
        let mut row = ResultOccurrence::from_reference(document, reference.clone());
        self.append_occurrence(&mut row)?;
        Ok(row.sequence)
    }

    pub(crate) fn append_occurrence(
        &mut self,
        row: &mut ResultOccurrence,
    ) -> Result<(), ResultIndexError> {
        row.sequence = self.sequence;
        // Consecutive hits usually share a source. Keep one previous value even
        // across flushes, without assuming that metadata is constant per document.
        let source = (
            std::mem::take(&mut row.source_name),
            row.source_metadata.take(),
        );
        let mut bytes = LimitedBytes(Vec::new());
        // Nested graph and interpretation records can omit fields. Keep their names
        // so an omitted value never shifts the remaining fields in a positional record.
        let encoded =
            if row.reference.interpretations.is_empty()
                && !row.reference.graph_bindings.iter().any(|binding| {
                    matches!(binding, lingrep_core::fsm::GraphBinding::Document { .. })
                })
            {
                rmp_serde::encode::write(&mut bytes, row)
            } else {
                rmp_serde::encode::write_named(&mut bytes, row)
            };
        (row.source_name, row.source_metadata) = source;
        encoded.map_err(|_| ResultIndexError::BudgetExceeded)?;
        let sequence = integer(self.sequence)?;
        let previous = self.last_source.as_ref().filter(|(_, (name, metadata))| {
            *name == row.source_name && *metadata == row.source_metadata
        });
        let source_id = previous.map_or(sequence, |(id, _)| *id);
        let mut new_source = LimitedBytes(Vec::new());
        if previous.is_none() {
            rmp_serde::encode::write(&mut new_source, &(&row.source_name, &row.source_metadata))
                .map_err(|_| ResultIndexError::BudgetExceeded)?;
        }
        let added = bytes.0.len() + new_source.0.len();
        if self.buffered.len() >= BUFFER_ROWS || self.buffered_bytes + added > BUFFER_BYTES {
            self.flush()?;
        }
        self.buffered_bytes += added;
        if source_id == sequence {
            self.last_source = Some((
                source_id,
                (row.source_name.clone(), row.source_metadata.clone()),
            ));
            self.sources.push((source_id, new_source.0));
        }
        self.buffered.push(BufferedRow {
            sequence,
            document: integer(row.document_ordinal)?,
            sentence: integer(row.reference.sentence_index)?,
            pattern: row.reference.pattern_key.index() as i64,
            source_id,
            payload: bytes.0,
        });
        self.sequence += 1;
        Ok(())
    }

    pub(crate) fn record_length(
        &mut self,
        document: u64,
        tokens: u64,
    ) -> Result<(), ResultIndexError> {
        self.lengths.push((integer(document)?, integer(tokens)?));
        if self.lengths.len() >= BUFFER_ROWS {
            self.flush_lengths()?;
        }
        Ok(())
    }

    fn flush_lengths(&mut self) -> Result<(), ResultIndexError> {
        if self.lengths.is_empty() {
            return Ok(());
        }
        self.runtime
            .block_on(async {
                make_room(
                    &mut self.connection,
                    &mut self.reservation,
                    64 * self.lengths.len() as u64,
                )
                .await?;
                let mut lengths =
                    QueryBuilder::<Sqlite>::new("INSERT INTO lengths (document,tokens) ");
                lengths.push_values(self.lengths.drain(..), |mut values, (document, tokens)| {
                    values.push_bind(document).push_bind(tokens);
                });
                lengths
                    .build()
                    .persistent(false)
                    .execute(&mut self.connection)
                    .await
            })
            .map_err(database)?;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), ResultIndexError> {
        if self.buffered.is_empty() {
            return Ok(());
        }
        let mut matches = QueryBuilder::<Sqlite>::new(
            "INSERT INTO matches (sequence, pattern, document, sentence, source_id, payload) ",
        );
        matches.push_values(&self.buffered, |mut values, row| {
            values
                .push_bind(row.sequence)
                .push_bind(row.pattern)
                .push_bind(row.document)
                .push_bind(row.sentence)
                .push_bind(row.source_id)
                .push_bind(&row.payload);
        });
        let mut documents = QueryBuilder::<Sqlite>::new(
            "INSERT INTO documents (pattern, document, first_sequence, first_sentence, matches) ",
        );
        documents.push_values(&self.buffered, |mut values, row| {
            values
                .push_bind(row.pattern)
                .push_bind(row.document)
                .push_bind(row.sequence)
                .push_bind(row.sentence)
                .push("1");
        });
        documents
            .push(" ON CONFLICT(pattern, document) DO UPDATE SET matches = documents.matches + 1");
        self.runtime
            .block_on(async {
                let bytes = self.buffered_bytes + 128 * self.buffered.len();
                make_room(
                    &mut self.connection,
                    &mut self.reservation,
                    (2 * bytes) as u64,
                )
                .await?;
                if !self.sources.is_empty() {
                    let mut sources =
                        QueryBuilder::<Sqlite>::new("INSERT INTO sources (source_id, source) ");
                    sources.push_values(self.sources.drain(..), |mut values, (id, data)| {
                        values.push_bind(id).push_bind(data);
                    });
                    sources
                        .build()
                        .persistent(false)
                        .execute(&mut self.connection)
                        .await?;
                }
                matches
                    .build()
                    .persistent(false)
                    .execute(&mut self.connection)
                    .await?;
                documents
                    .build()
                    .persistent(false)
                    .execute(&mut self.connection)
                    .await
            })
            .map_err(database)?;
        self.buffered.clear();
        self.buffered_bytes = 0;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Arc<ResultIndex>, ResultIndexError> {
        self.flush()?;
        self.flush_lengths()?;
        self.runtime
            .block_on(async { sqlx::query("COMMIT").execute(&mut self.connection).await })
            .map_err(database)?;
        self.runtime
            .block_on(self.connection.close())
            .map_err(database)?;
        ResultIndex::open(
            self.directory,
            self.reservation.space,
            self.publication_attributes,
        )
    }
}

impl ResultIndex {
    pub(crate) fn private_directory() -> Result<TempDir, ResultIndexError> {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        builder
            .tempdir()
            .map_err(|error| ResultIndexError::Storage(error.to_string()))
    }

    pub(crate) fn database_path(&self) -> std::path::PathBuf {
        self.directory.path().join("results.sqlite3")
    }

    pub(crate) fn open(
        directory: TempDir,
        mut space: TempReservation,
        publication_attributes: Arc<[AttributeKey]>,
    ) -> Result<Arc<Self>, ResultIndexError> {
        let path = directory.path().join("results.sqlite3");
        retain_database_bytes(&mut space, &path)?;
        let options = SqliteConnectOptions::new()
            .filename(path)
            .read_only(true)
            .pragma("cache_size", "-2048")
            .pragma("query_only", "ON");
        let pool = tokio::runtime::Handle::current()
            .block_on(
                SqlitePoolOptions::new()
                    .max_connections(1)
                    .connect_with(options),
            )
            .map_err(database)?;
        Ok(Arc::new(ResultIndex {
            groups: Default::default(),
            pool,
            workbench: Default::default(),
            sorted: tokio::sync::Mutex::new(VecDeque::new()),
            directory,
            _reservation: space,
            publication_attributes,
        }))
    }
}

struct LimitedBytes(Vec<u8>);
impl Write for LimitedBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > RECORD_BYTES {
            return Err(std::io::Error::other("result record exceeds budget"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) mod bindings {
    use lingrep_core::corpus::conllu::EnhancedNodeId;
    use lingrep_core::fsm::{GraphBinding, GraphNodeAttribute};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    enum Node {
        Word(usize),
        Empty(usize, usize),
    }
    impl From<EnhancedNodeId> for Node {
        fn from(value: EnhancedNodeId) -> Self {
            match value {
                EnhancedNodeId::Word { token_index } => Self::Word(token_index),
                EnhancedNodeId::Empty { boundary, subindex } => Self::Empty(boundary, subindex),
            }
        }
    }
    impl From<Node> for EnhancedNodeId {
        fn from(value: Node) -> Self {
            match value {
                Node::Word(token_index) => Self::Word { token_index },
                Node::Empty(boundary, subindex) => Self::Empty { boundary, subindex },
            }
        }
    }
    #[derive(Serialize, Deserialize)]
    enum Binding {
        Node {
            name: compact_str::CompactString,
            node: Node,
            attributes: Vec<(
                lingrep_core::token_match::AttributeKey,
                compact_str::CompactString,
            )>,
        },
        Edge {
            name: compact_str::CompactString,
            head: Node,
            dependent: Node,
            relation: compact_str::CompactString,
        },
        Count {
            name: compact_str::CompactString,
            value: Option<usize>,
        },
        Measure {
            name: compact_str::CompactString,
            value: lingrep_core::fsm::Measurement,
        },
        Document {
            name: compact_str::CompactString,
            value: Box<lingrep_core::corpus::document_relations::DocumentBinding>,
        },
    }
    #[derive(Serialize)]
    enum BorrowedBinding<'a> {
        Node {
            name: &'a compact_str::CompactString,
            node: Node,
            #[serde(serialize_with = "serialize_attributes")]
            attributes: &'a [GraphNodeAttribute],
        },
        Edge {
            name: &'a compact_str::CompactString,
            head: Node,
            dependent: Node,
            relation: &'a compact_str::CompactString,
        },
        Count {
            name: &'a compact_str::CompactString,
            value: Option<usize>,
        },
        Measure {
            name: &'a compact_str::CompactString,
            value: lingrep_core::fsm::Measurement,
        },
        Document {
            name: &'a compact_str::CompactString,
            value: &'a lingrep_core::corpus::document_relations::DocumentBinding,
        },
    }
    fn serialize_attributes<S: Serializer>(
        values: &&[GraphNodeAttribute],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(
            values
                .iter()
                .map(|attribute| (&attribute.name, &attribute.value)),
        )
    }
    pub fn serialize<S: Serializer>(
        values: &[GraphBinding],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(values.iter().map(|value| match value {
            GraphBinding::Node {
                name,
                node,
                attributes,
            } => BorrowedBinding::Node {
                name,
                node: (*node).into(),
                attributes,
            },
            GraphBinding::Measure { name, value } => BorrowedBinding::Measure {
                name,
                value: *value,
            },
            GraphBinding::Count { name, value } => BorrowedBinding::Count {
                name,
                value: *value,
            },
            GraphBinding::Document { name, value } => BorrowedBinding::Document { name, value },
            GraphBinding::Edge {
                name,
                head,
                dependent,
                relation,
            } => BorrowedBinding::Edge {
                name,
                head: (*head).into(),
                dependent: (*dependent).into(),
                relation,
            },
        }))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Box<[GraphBinding]>, D::Error> {
        Ok(Vec::<Binding>::deserialize(deserializer)?
            .into_iter()
            .map(|value| match value {
                Binding::Node {
                    name,
                    node,
                    attributes,
                } => GraphBinding::Node {
                    name,
                    node: node.into(),
                    attributes: attributes
                        .into_iter()
                        .map(|(name, value)| GraphNodeAttribute { name, value })
                        .collect(),
                },
                Binding::Document { name, value } => GraphBinding::Document { name, value },
                Binding::Measure { name, value } => GraphBinding::Measure { name, value },
                Binding::Count { name, value } => GraphBinding::Count { name, value },
                Binding::Edge {
                    name,
                    head,
                    dependent,
                    relation,
                } => GraphBinding::Edge {
                    name,
                    head: head.into(),
                    dependent: dependent.into(),
                    relation,
                },
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{CaptureKey, CaptureSpanRef, LexicalMatchRef};
    use lingrep_core::corpus::conllu::EnhancedNodeId;
    use lingrep_core::fsm::{GraphBinding, GraphNodeAttribute};

    pub(super) fn reference(sentence: u64, pattern: usize) -> MatchRef {
        MatchRef {
            basic_dependency: Some(Box::new(lingrep_core::fsm::BasicDependency {
                head: 1,
                dependent: 2,
                relation: "obj".into(),
            })),
            sentence_index: sentence,
            span: 2..4,
            pattern_key: PatternKey::new(pattern).unwrap(),
            captures: vec![CaptureSpanRef {
                capture_key: CaptureKey::new(0).unwrap(),
                span: 2..3,
            }]
            .into(),
            graph_bindings: vec![
                GraphBinding::Node {
                    name: "n".into(),
                    node: EnhancedNodeId::Empty {
                        boundary: 2,
                        subindex: 1,
                    },
                    attributes: vec![GraphNodeAttribute {
                        name: lingrep_core::token_match::AttributeKey::new("text").unwrap(),
                        value: "語".into(),
                    }]
                    .into(),
                },
                GraphBinding::Measure {
                    name: "mean_depth".into(),
                    value: lingrep_core::fsm::Measurement::Number {
                        sum: 3,
                        count: std::num::NonZeroU64::new(2).unwrap(),
                    },
                },
                GraphBinding::Count {
                    name: "observed".into(),
                    value: Some(0),
                },
                GraphBinding::Count {
                    name: "unknown".into(),
                    value: None,
                },
                GraphBinding::Edge {
                    name: "e".into(),
                    head: EnhancedNodeId::Word { token_index: 1 },
                    dependent: EnhancedNodeId::Empty {
                        boundary: 2,
                        subindex: 1,
                    },
                    relation: "nsubj".into(),
                },
            ]
            .into(),
            interpretations: Box::default(),
            lexical: Some(LexicalMatchRef {
                term: "語彙".into(),
                matched_by: vec!["lemma".into(), "norm".into()].into(),
            }),
            in_chain: true,
        }
    }

    pub(super) fn test_budget() -> Arc<TempBudget> {
        Arc::new(TempBudget::new(SERVER_DISK_BUDGET))
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(24))]
        #[test]
        fn publication_order_survives_paging(
            choices in proptest::collection::vec(0u8..32, 1..65),
            size in 1usize..14,
        ) {
            use lingrep_core::fsm::{Interpretation, RoleOccurrence};
            let mut ordinals = [0, 0];
            let expected: Vec<_> = choices.into_iter().enumerate().map(|(i, bits)| {
                let pattern = usize::from(bits & 1);
                let mut hit = reference(i as u64 / 4, pattern);
                if bits & 2 == 0 { hit.lexical = None; }
                if bits & 4 == 0 { hit.graph_bindings = Box::default(); }
                if bits & 8 != 0 {
                    hit.interpretations = Box::new([Interpretation {
                        roles: Box::new([RoleOccurrence {role:"object".into(), start:2, end:3, labels: Default::default()}]),
                        classification: Default::default()
                    }]);
                }
                if bits & 16 != 0 { hit.captures[0].span = 3..4; }
                let mut row = ResultOccurrence::from_reference(i as u64 / 12,hit);
                row.source_name = format!("book-{}", i / 12).into();
                if bits & 2 != 0 {
                    row.source_metadata = Some(Arc::new(serde_json::Map::from_iter([
                        ("chapter".into(), serde_json::json!(i / 5))
                    ])));
                }
                row.sequence = i as u64;
                row.pattern_ordinal = ordinals[pattern];
                ordinals[pattern] += 1;
                row
            }).collect();
            tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap().block_on(async {
                let input = expected.clone();
                let index = tokio::task::spawn_blocking(move || {
                    let mut writer = ResultIndexWriter::new(Arc::from([]), &test_budget()).unwrap();
                    for mut row in input { writer.append_occurrence(&mut row).unwrap(); }
                    writer.finish().unwrap()
                }).await.unwrap();
                for (i, chunk) in expected.chunks(size).enumerate() {
                    assert_eq!(index.export_page((i*size) as i64-1,size).await.unwrap(),chunk);
                }
                for pattern in 0..2 {
                    let key = PatternKey::new(pattern).unwrap();
                    let selected:Vec<_> = expected.iter().filter(|r|r.reference.pattern_key==key).cloned().collect();
                    for (i,chunk) in selected.chunks(size).enumerate() {
                        assert_eq!(index.at_rank(key,(i*size) as u64,size).await.unwrap(),chunk);
                    }
                    assert!(index.at_rank(key,selected.len() as u64,size).await.unwrap().is_empty());
                }
            });
        }
    }

    #[tokio::test]
    async fn samples_match_scoped_pages_in_first_occurrence_order() {
        let index = tokio::task::spawn_blocking(|| {
            let mut writer = ResultIndexWriter::new(Arc::from([]), &test_budget()).unwrap();
            for doc in [9, 2, 7, 5, 4, 3, 1] {
                writer.record_length(doc, 10).unwrap();
            }
            for (sentence, doc) in [9, 2, 9, 7, 9, 2, 5, 9, 4, 3, 1].into_iter().enumerate() {
                writer.append(doc, &reference(sentence as u64, 0)).unwrap();
                if sentence % 2 == 0 {
                    writer.append(doc, &reference(sentence as u64, 1)).unwrap();
                }
            }
            writer.finish().unwrap()
        })
        .await
        .unwrap();
        for pattern in 0..=2 {
            let key = PatternKey::new(pattern).unwrap();
            for (offset, per_work) in [(0, 1), (0, 3), (1, 2), (5, 3), (7, 1)] {
                let mut expected = Vec::new();
                for doc in index.documents(key, offset, 5).await.unwrap().documents {
                    let page = index
                        .page(key, Some(doc.ordinal), -1, per_work)
                        .await
                        .unwrap();
                    expected.extend(page.rows.into_iter().map(|row| (page.matches_total, row)));
                }
                assert_eq!(
                    index
                        .ranked_works(key, WorkOrder::Corpus, offset, 5, Some(per_work))
                        .await
                        .unwrap()
                        .into_iter()
                        .flat_map(|work| work.rows.into_iter().map(move |row| (work.matches, row)))
                        .collect::<Vec<_>>(),
                    expected
                );
            }
        }
    }

    #[tokio::test]
    async fn indexed_overlap_counts_and_pages_use_published_occurrence_sequences() {
        use crate::published_overlaps::{OverlapRelation, PAGE_SIZE, compare};

        let index = tokio::task::spawn_blocking(|| {
            let mut writer = ResultIndexWriter::new(Arc::from([]), &test_budget()).unwrap();
            let entries = [
                (0, 0, 2..5),
                (0, 1, 0..2),
                (0, 1, 1..3),
                (0, 1, 2..5),
                (0, 1, 2..5),
                (0, 1, 3..4),
                (0, 1, 4..6),
                (0, 1, 1..6),
                (1, 0, 2..5),
                (2, 1, 2..5),
            ];
            for (sentence, pattern, span) in entries {
                let mut item = reference(sentence, pattern);
                item.span = span;
                writer.append(0, &item).unwrap();
            }
            for sentence in 3..3 + PAGE_SIZE as u64 {
                for pattern in 0..=1 {
                    writer.append(0, &reference(sentence, pattern)).unwrap();
                }
            }
            writer.finish().unwrap()
        })
        .await
        .unwrap();
        let left = PatternKey::new(0).unwrap();
        let right = PatternKey::new(1).unwrap();
        let page = compare(&index, left, right, None, 0).await.unwrap();
        assert_eq!(page.counts, [PAGE_SIZE as u64 + 2, 1, 1, 2]);
        let same = compare(&index, left, right, Some(OverlapRelation::Equal), 0)
            .await
            .unwrap();
        assert_eq!(same.hits.len(), PAGE_SIZE);
        assert_eq!(
            same.hits[..2]
                .iter()
                .map(|hit| (hit.focus.sequence, hit.other.sequence))
                .collect::<Vec<_>>(),
            [(0, 3), (0, 4)],
        );
        let next = compare(
            &index,
            left,
            right,
            Some(OverlapRelation::Equal),
            same.next.unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(next.hits.len(), 2);
        assert!(next.next.is_none());
        assert_eq!(page.counts, next.counts);
    }

    #[tokio::test]
    async fn server_budget_follows_the_database_until_the_last_reader_drops() {
        let budget = Arc::new(TempBudget::new(DISK_BUDGET));
        let index = tokio::task::spawn_blocking({
            let budget = Arc::clone(&budget);
            move || {
                ResultIndexWriter::new(Arc::from([]), &budget)
                    .unwrap()
                    .finish()
                    .unwrap()
            }
        })
        .await
        .unwrap();
        let bytes = index
            .directory
            .path()
            .join("results.sqlite3")
            .metadata()
            .unwrap()
            .len();
        assert_eq!(budget.used_bytes(), bytes);
        let reading_export = Arc::clone(&index);
        drop(index);

        let scope = SortScope {
            filter: String::new(),
            pattern: PatternKey::new(0).unwrap(),
            document: None,
            order: ConcordanceOrder::Matched,
        };
        assert!(budget.try_reserve(DISK_BUDGET).is_err());
        drop(reading_export);
        assert_eq!(budget.used_bytes(), 0);
        let mut sort = SortedIndex::open(scope, budget.try_reserve(DISK_BUDGET).unwrap().into())
            .await
            .unwrap();
        assert_eq!(budget.used_bytes(), DISK_BUDGET);
        sort.finish().await.unwrap();
        assert!(budget.used_bytes() < DISK_BUDGET);
        drop(sort);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sorted_pages_include_late_occurrences_and_keep_sequence_ties_across_pages() {
        let index = tokio::task::spawn_blocking(|| {
            let mut writer = ResultIndexWriter::new(Arc::from([]), &test_budget()).unwrap();
            for sequence in 0..2_003 {
                writer
                    .append(sequence % 2, &reference(sequence, 0))
                    .unwrap();
            }
            writer.finish().unwrap()
        })
        .await
        .unwrap();
        let scope = SortScope {
            filter: String::new(),
            pattern: PatternKey::new(0).unwrap(),
            document: Some(0),
            order: ConcordanceOrder::Matched,
        };
        let mut ordered = SortedIndex::open(
            scope.clone(),
            test_budget().try_reserve(DISK_BUDGET).unwrap().into(),
        )
        .await
        .unwrap();
        let mut after = -1;
        loop {
            let rows = index
                .scan_batch(scope.pattern, scope.document, after)
                .await
                .unwrap();
            let Some(last) = rows.last() else { break };
            after = last.sequence as i64;
            let keys = rows
                .iter()
                .map(|row| (row.sequence, vec![u8::from(row.sequence < 2_000)]))
                .collect::<Vec<_>>();
            ordered.append(&keys).await.unwrap();
        }
        ordered.finish().await.unwrap();
        let page = ordered.page(&index, 0, 1).await.unwrap();
        assert_eq!(page.rows[0].sequence, 2_000);
        assert_eq!(
            (page.matches_total, page.previous, page.next),
            (1_002, None, Some(1))
        );
        let next = ordered.page(&index, 1, 1).await.unwrap();
        assert_eq!(next.rows[0].sequence, 2_002);
        assert_eq!(
            (next.start, next.previous, next.next),
            (1, Some(0), Some(2))
        );
        assert_eq!(
            ordered.page(&index, 2, 1).await.unwrap().rows[0].sequence,
            0
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pages_preserve_complete_references_and_global_occurrences_across_documents() {
        let index = tokio::task::spawn_blocking(|| {
            let mut writer = ResultIndexWriter::new(Arc::from([]), &test_budget()).unwrap();
            for sequence in 0..7 {
                writer
                    .append(sequence / 3, &reference(sequence, (sequence % 2) as usize))
                    .unwrap();
            }
            writer.finish().unwrap()
        })
        .await
        .unwrap();
        let p = PatternKey::new(0).unwrap();
        let page = index.page(p, None, -1, 2).await.unwrap();
        assert_eq!(
            page.rows.iter().map(|r| r.sequence).collect::<Vec<_>>(),
            [0, 2]
        );
        assert_eq!(
            (page.matches_total, page.start, page.previous, page.next),
            (4, 0, None, Some(2))
        );
        let last = index.page(p, None, 2, 2).await.unwrap();
        assert_eq!(
            last.rows.iter().map(|r| r.sequence).collect::<Vec<_>>(),
            [4, 6]
        );
        assert_eq!((last.start, last.previous, last.next), (2, Some(-1), None));
        assert_eq!(
            index.reference(4).await.unwrap().unwrap(),
            ResultOccurrence {
                sequence: 4,
                ..ResultOccurrence::from_reference(1, reference(4, 0))
            }
        );
        let scoped = index.page(p, Some(1), -1, 30).await.unwrap();
        assert_eq!(
            scoped.rows,
            vec![index.reference(4).await.unwrap().unwrap()]
        );
        assert_eq!(index.count(p, Some(1)).await.unwrap(), 1);
        let docs = index.documents(p, 0, 2).await.unwrap();
        assert_eq!(docs.total, 3);
        assert_eq!(
            docs.documents,
            vec![
                ResultDocument {
                    ordinal: 0,
                    first_sequence: 0,
                    first_sentence: 0,
                    matches: 2
                },
                ResultDocument {
                    ordinal: 1,
                    first_sequence: 4,
                    first_sentence: 4,
                    matches: 1
                }
            ]
        );
        assert_eq!(
            index.documents(p, 2, 100).await.unwrap().documents[0].ordinal,
            2
        );
        let mut all = vec![];
        let mut after = -1;
        loop {
            let rows = index.export_page(after, 2).await.unwrap();
            if rows.is_empty() {
                break;
            }
            after = rows.last().unwrap().sequence as i64;
            all.extend(rows);
        }
        assert_eq!(
            all,
            (0..7)
                .map(|sequence| ResultOccurrence {
                    sequence,
                    ..ResultOccurrence::from_reference(
                        sequence / 3,
                        reference(sequence, (sequence % 2) as usize)
                    )
                })
                .collect::<Vec<_>>()
        );
        for document in [None, Some(0), Some(1), Some(3)] {
            let expected: Vec<_> = all
                .iter()
                .filter(|r| r.sequence % 2 == 0 && document.is_none_or(|d| r.document_ordinal == d))
                .cloned()
                .collect();
            for after in -1..=8 {
                for limit in [0_usize, 1, 2, usize::MAX] {
                    let page = index.page(p, document, after, limit).await.unwrap();
                    let start = expected.partition_point(|r| r.sequence as i64 <= after);
                    let end = start.saturating_add(limit.max(1)).min(expected.len());
                    assert_eq!(page.rows, expected[start..end]);
                    assert_eq!(page.matches_total, expected.len() as u64);
                    assert_eq!(page.start, start as u64);
                    let previous = (start > 0).then(|| {
                        expected[..start]
                            .iter()
                            .rev()
                            .nth(limit.max(1))
                            .map_or(-1, |r| r.sequence as i64)
                    });
                    assert_eq!(page.previous, previous);
                    assert_eq!(
                        page.next,
                        (end < expected.len()).then(|| expected[end - 1].sequence)
                    );
                }
            }
        }
        let path = index.directory.path().to_owned();
        assert!(path.exists());
        drop(index);
        assert!(!path.exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn response_limits_and_writer_batch_boundaries_preserve_exact_totals() {
        let index = tokio::task::spawn_blocking(|| {
            let mut writer = ResultIndexWriter::open(
                Arc::from([]),
                Arc::new(TempBudget::new(256 * 1024))
                    .try_reserve(64 * 1024)
                    .unwrap()
                    .into(),
            )
            .unwrap();
            for sequence in 0..600 {
                writer.append(sequence, &reference(sequence, 0)).unwrap();
            }
            writer.finish().unwrap()
        })
        .await
        .unwrap();
        let p = PatternKey::new(0).unwrap();
        assert!(index._reservation.held_bytes() > 64 * 1024);
        let page = index.page(p, None, 255, usize::MAX).await.unwrap();
        assert_eq!(page.rows.len(), 344);
        assert_eq!(page.rows.first().unwrap().sequence, 256);
        assert_eq!(
            (page.start, page.matches_total, page.previous, page.next),
            (256, 600, Some(-1), None)
        );
        assert_eq!(
            index
                .documents(p, 0, usize::MAX)
                .await
                .unwrap()
                .documents
                .len(),
            100
        );
        assert_eq!(index.documents(p, 0, 1).await.unwrap().total, 600);
        assert_eq!(index.export_page(-1, usize::MAX).await.unwrap().len(), 256);
        assert!(matches!(
            index.page(p, None, -2, 30).await,
            Err(ResultIndexError::InvalidPosition)
        ));
        assert!(index.reference(600).await.unwrap().is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn repeated_sources_fit_across_batches_without_losing_metadata() {
        let (index, last) = tokio::task::spawn_blocking(|| {
            let mut writer = ResultIndexWriter::new(Arc::from([]), &test_budget()).unwrap();
            let mut row = ResultOccurrence::from_reference(0, reference(0, 0));
            row.source_name = "book".into();
            row.source_metadata = Some(Arc::new(serde_json::Map::from_iter([(
                "title".into(),
                serde_json::json!("x".repeat(16 * 1024)),
            )])));
            for _ in 0..=BUFFER_ROWS {
                writer.append_occurrence(&mut row).unwrap();
            }
            (writer.finish().unwrap(), row)
        })
        .await
        .unwrap();
        assert!(index.database_path().metadata().unwrap().len() < 1024 * 1024);
        assert_eq!(index.reference(last.sequence).await.unwrap(), Some(last));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn journal_budget_exhaustion_drops_incomplete_files() {
        let path = tokio::task::spawn_blocking(|| {
            let mut writer = ResultIndexWriter::open(
                Arc::from([]),
                Arc::new(TempBudget::new(32 * 1024))
                    .try_reserve(32 * 1024)
                    .unwrap()
                    .into(),
            )
            .unwrap();
            let path = writer.directory.path().to_owned();
            let mut large = reference(0, 0);
            large.lexical.as_mut().unwrap().term = "x".repeat(20 * 1024);
            writer.append(0, &large).unwrap();
            assert!(matches!(
                writer.finish(),
                Err(ResultIndexError::BudgetExceeded)
            ));
            path
        })
        .await
        .unwrap();
        assert!(!path.exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn document_entry_neighbors_and_batch_counts_match_document_order() {
        let index = tokio::task::spawn_blocking(|| {
            let mut writer = ResultIndexWriter::new(Arc::from([]), &test_budget()).unwrap();
            for (doc, sent) in [(10, 0), (10, 1), (20, 5), (30, 9), (30, 10), (30, 11)] {
                writer.append(doc, &reference(sent, 0)).unwrap();
            }
            writer.finish().unwrap()
        })
        .await
        .unwrap();
        let p = PatternKey::new(0).unwrap();
        assert_eq!(index.document_count(p).await.unwrap(), 3);
        let d20 = index.document_entry(p, 20).await.unwrap().unwrap();
        assert_eq!(d20.ordinal, 20);
        assert_eq!(d20.first_sequence, 2);
        assert_eq!(d20.first_sentence, 5);
        assert_eq!(d20.matches, 1);
        assert!(index.document_entry(p, 99).await.unwrap().is_none());

        assert_eq!(
            index.document_neighbors(p, 0).await.unwrap(),
            (0, None, Some(20))
        );
        assert_eq!(
            index.document_neighbors(p, 2).await.unwrap(),
            (1, Some(10), Some(30))
        );
        assert_eq!(
            index.document_neighbors(p, 3).await.unwrap(),
            (2, Some(20), None)
        );

        for (document, first_sequence) in [(10, 0), (20, 2), (30, 3)] {
            let (_, previous, next) = index.document_neighbors(p, first_sequence).await.unwrap();
            assert_eq!(
                index.adjacent_documents(p, document).await.unwrap(),
                (previous, next)
            );
        }
        assert_eq!(index.adjacent_documents(p, 99).await.unwrap(), (None, None));

        let counts = index.document_matches(p, &[30, 10, 99]).await.unwrap();
        assert_eq!(counts.get(&10), Some(&2));
        assert_eq!(counts.get(&30), Some(&3));
        assert_eq!(counts.get(&99), None);
        assert!(index.document_matches(p, &[]).await.unwrap().is_empty());
    }
}
