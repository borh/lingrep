use super::*;
use std::collections::VecDeque;

#[derive(Deserialize)]
pub(super) struct Difference {
    baseline: String,
    #[serde(default)]
    offset: u64,
    gained: Option<bool>,
    #[serde(default)]
    rows_only: bool,
}

struct Cursor {
    index: Arc<ResultIndex>,
    page: VecDeque<ResultOccurrence>,
    after: i64,
    done: bool,
}

impl Cursor {
    fn new(index: Arc<ResultIndex>) -> Self {
        Self {
            index,
            page: VecDeque::new(),
            after: -1,
            done: false,
        }
    }

    async fn sentence(&mut self) -> Result<Option<u64>> {
        if self.page.is_empty() && !self.done {
            let page = self
                .index
                .export_page(self.after, 256)
                .await
                .map_err(unavailable)?;
            self.done = page.len() < 256;
            if let Some(row) = page.last() {
                self.after = row.sequence as i64;
            }
            self.page = page.into();
        }
        Ok(self.page.front().map(|row| row.reference.sentence_index))
    }
}

#[derive(Serialize)]
struct Change {
    gained: bool,
    sequence: u64,
    sentence: u64,
    document: u64,
    pattern: String,
    start: usize,
    end: usize,
}

// Keys belong to a single catalog. Compare names and qualified paths across runs.
fn identify(
    row: ResultOccurrence,
    snapshot: &CompletedSnapshot,
    gained: bool,
) -> Result<(impl Ord + '_, Change)> {
    let crate::snapshot::MatchRef {
        sentence_index,
        span,
        pattern_key,
        captures,
        graph_bindings,
        interpretations,
        basic_dependency,
        lexical,
        in_chain,
    } = row.reference;
    let pattern = &snapshot.pattern(pattern_key).ok_or_else(expired)?.name;
    let captures = captures
        .into_vec()
        .into_iter()
        .map(|c| {
            snapshot
                .capture(c.capture_key)
                .map(|d| (&d.path, c.span.start, c.span.end))
                .ok_or_else(expired)
        })
        .collect::<Result<Vec<_>>>()?;
    let change = Change {
        gained,
        sequence: row.sequence,
        sentence: sentence_index,
        document: row.document_ordinal,
        pattern: pattern.clone(),
        start: span.start,
        end: span.end,
    };
    let dependency = basic_dependency.map(|edge| (edge.head, edge.dependent, edge.relation));
    let lexical = lexical.map(|hit| (hit.term, hit.matched_by));
    let identity = (
        span.start,
        span.end,
        pattern,
        captures,
        graph_bindings,
        interpretations,
        dependency,
        lexical,
        in_chain,
    );
    Ok((identity, change))
}

pub(super) async fn difference(
    State(store): State<RequestStore>,
    Path(id): Path<String>,
    Query(query): Query<Difference>,
) -> Result<Json<Value>> {
    let _permit = store.coordinators.acquire_reading_permit().await;
    let (before, _, old) = completed(&store, &query.baseline).await?;
    let (after, _, new) = completed(&store, &id).await?;
    if before.corpus_identity != after.corpus_identity {
        return Err(invalid("Choose runs from the same corpus and analysis."));
    }
    let (mut left, mut right) = (Cursor::new(old), Cursor::new(new));
    let mut rows = Vec::new();
    let (mut lost, mut gained, mut documents, mut filtered) = (0_u64, 0_u64, 0_u64, 0_u64);
    let mut last = None;
    while let Some(sentence) = left
        .sentence()
        .await?
        .into_iter()
        .chain(right.sentence().await?)
        .min()
    {
        let mut remaining = BTreeMap::<_, VecDeque<Change>>::new();
        while left.sentence().await? == Some(sentence) {
            let (key, row) = identify(left.page.pop_front().ok_or_else(expired)?, &before, false)?;
            remaining.entry(key).or_default().push_back(row);
        }
        let mut record = |row: Change| {
            if last != Some(row.document) {
                documents += 1;
                last = Some(row.document);
            }
            if row.gained {
                gained += 1;
            } else {
                lost += 1;
            }
            if query.gained.is_none_or(|g| g == row.gained) {
                if filtered >= query.offset && rows.len() < 40 {
                    rows.push(row);
                }
                filtered += 1;
            }
        };
        while right.sentence().await? == Some(sentence) {
            let (key, row) = identify(right.page.pop_front().ok_or_else(expired)?, &after, true)?;
            if remaining
                .get_mut(&key)
                .and_then(VecDeque::pop_front)
                .is_none()
            {
                record(row);
            }
        }
        for row in remaining.into_values().flatten() {
            record(row);
        }
        if query.rows_only && rows.len() == 40 {
            break;
        }
    }
    if query.rows_only {
        return Ok(Json(json!({"rows":rows})));
    }
    Ok(Json(
        json!({"gained":gained,"lost":lost,"documents":documents,"rows":rows,"total":filtered,
        "sentences":[before.observed_sentences,after.observed_sentences]}),
    ))
}
