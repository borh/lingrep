use std::sync::{Arc, LazyLock, Mutex, Weak};

use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use unicode_segmentation::UnicodeSegmentation;

use super::Context;
use crate::handlers::server_error;
use crate::pattern_detail::{FIRST_PAGE, HitDimensions, PatternDetailProjection, ProjectedHit};
use crate::result_index::{ResultOccurrence, SortedIndex};
use crate::snapshot::{CompletedSnapshot, PatternKey};

pub(super) use crate::result_index::WorkbenchQuery as Query;
use crate::result_index::{WorkbenchOrder as Order, WorkbenchRanking as Ranking};

#[derive(Default, Clone)]
pub(super) struct Cache(Arc<Mutex<Option<Entry>>>);

struct Entry {
    snapshot: Weak<CompletedSnapshot>,
    key: PatternKey,
    rows: Arc<Rows>,
}

pub(super) struct Rows {
    pub hits: Vec<ProjectedHit>,
    pub has_sections: bool,
}

impl Cache {
    pub fn get(&self, snapshot: &Arc<CompletedSnapshot>, key: PatternKey) -> Option<Arc<Rows>> {
        let guard = self.0.lock().ok()?;
        let entry = guard.as_ref()?;
        (entry.key == key && entry.snapshot.ptr_eq(&Arc::downgrade(snapshot)))
            .then(|| Arc::clone(&entry.rows))
    }

    pub fn remember(&self, snapshot: &Arc<CompletedSnapshot>, key: PatternKey, rows: &Arc<Rows>) {
        if rows.hits.len() <= FIRST_PAGE {
            return;
        }
        let bytes = rows.hits.capacity() * size_of::<ProjectedHit>()
            + rows
                .hits
                .iter()
                .map(|hit| {
                    hit.left.capacity()
                        + hit.key.capacity()
                        + hit.right.capacity()
                        + size_of_val(&*hit.section_indices)
                        + size_of_val(&*hit.section_labels)
                        + hit
                            .section_labels
                            .iter()
                            .map(String::capacity)
                            .sum::<usize>()
                })
                .sum::<usize>();
        if bytes <= 16 * 1024 * 1024
            && let Ok(mut slot) = self.0.lock()
        {
            *slot = Some(Entry {
                snapshot: Arc::downgrade(snapshot),
                key,
                rows: Arc::clone(rows),
            });
        }
    }
}

#[derive(askama::Template)]
#[template(path = "fragments/concordance_page.html")]
struct Page<'a> {
    rows: &'a [&'a ProjectedHit],
    sections: bool,
    total: usize,
    page: usize,
    workbench_id: &'a str,
    revision: u64,
    pattern_key: usize,
    lang: &'a str,
}

impl Page<'_> {
    fn page_rows(&self) -> &[&ProjectedHit] {
        self.rows
    }
    fn has_sections(&self) -> bool {
        self.sections
    }
}

impl Context {
    fn index(&self) -> &crate::result_index::ResultIndex {
        self.snapshot
            .result_index
            .as_deref()
            .expect("indexed request")
    }

    async fn batch(
        &self,
        rows: &[ResultOccurrence],
    ) -> Result<Vec<crate::pattern_detail::RetainedHitText>, Response> {
        let refs = rows.iter().map(|row| &row.reference).collect::<Vec<_>>();
        let mut hits = self.text(&refs).await?;
        for (hit, row) in hits.iter_mut().zip(rows) {
            hit.reference_ordinal = row.pattern_ordinal as usize;
        }
        Ok(hits)
    }
}
impl Query {
    fn matches(&self, hit: &ProjectedHit, query: &str) -> bool {
        self.surface.is_none_or(|v| hit.variation_index == v)
            && self.chained.is_none_or(|c| hit.in_chain == c)
            && match self.section.as_deref() {
                None => true,
                Some("none") => hit.section_indices.is_empty(),
                Some(id) => id
                    .parse()
                    .is_ok_and(|index| hit.section_indices.contains(&index)),
            }
            && (query.is_empty()
                || format!("{}{}{}", hit.left, hit.key, hit.right)
                    .to_lowercase()
                    .contains(query))
    }
    fn rank(&self, hit: &ProjectedHit) -> Vec<u8> {
        let Some(sort) = &self.sort else {
            return if self.descending {
                (!hit.reference_ordinal).to_be_bytes().to_vec()
            } else {
                Vec::new()
            };
        };
        static COLLATOR: LazyLock<icu_collator::CollatorBorrowed<'static>> = LazyLock::new(|| {
            icu_collator::Collator::try_new(icu_locale::locale!("ja").into(), Default::default())
                .expect("compiled Japanese collation data")
        });
        let text = match sort {
            Order::Match => hit.key.clone(),
            Order::Right => hit.right.clone(),
            Order::Left => hit.left.graphemes(true).rev().collect(),
            Order::Section => {
                let mut labels = hit.section_labels.to_vec();
                labels.sort_by(|a, b| COLLATOR.compare(a, b));
                labels.join(" / ")
            }
        };

        let mut key = vec![u8::from(*sort == Order::Section && text.is_empty())];
        let Ok(()) = COLLATOR.write_sort_key_to(&text, &mut key);
        if self.descending {
            key.push(0);
            for b in &mut key[1..] {
                *b = !*b;
            }
        }
        key
    }
    fn select<'a>(&self, rows: &'a [ProjectedHit]) -> Vec<&'a ProjectedHit> {
        let query = self.q.trim().to_lowercase();
        let mut hits = rows
            .iter()
            .filter(|h| self.matches(h, &query))
            .collect::<Vec<_>>();
        if self.sort.is_some() || self.descending {
            hits.sort_by_cached_key(|hit| self.rank(hit));
        }
        hits
    }

    async fn ranking(
        &self,
        context: &Context,
        dimensions: &HitDimensions<'_>,
        store: &crate::state::RequestStore,
    ) -> Result<Ranking, Response> {
        let key = context.key;
        let index = context.index();
        let mut slot = index.workbench.lock().await;
        let cached = slot.take();
        let ranking = if let Some(existing) = cached
            && {
                let entry = existing.lock().await;
                entry.scope.0 == key && entry.scope.1 == *self
            } {
            existing
        } else {
            let reservation = store
                .coordinators
                .reserve_index_storage()
                .await
                .map_err(server_error)?;
            let mut ranking = SortedIndex::open((key, self.clone()), reservation)
                .await
                .map_err(server_error)?;
            let mut after = -1;
            let q = self.q.trim().to_lowercase();
            loop {
                let batch = index
                    .scan_after(key, None, after, 256)
                    .await
                    .map_err(server_error)?;
                let Some(last) = batch.last() else { break };
                after = last.sequence as i64;
                let hits = dimensions.project(context.batch(&batch).await?);
                let keys = batch
                    .iter()
                    .zip(hits)
                    .filter(|(_, h)| self.matches(h, &q))
                    .map(|(row, h)| (row.sequence, self.rank(&h)))
                    .collect::<Vec<_>>();
                if !keys.is_empty() {
                    ranking.append(&keys).await.map_err(server_error)?;
                }
            }
            ranking.finish().await.map_err(server_error)?;
            Arc::new(tokio::sync::Mutex::new(ranking))
        };
        *slot = Some(Arc::clone(&ranking));
        Ok(ranking)
    }

    pub(super) async fn indexed(
        mut self,
        context: Context,
        store: &crate::state::RequestStore,
        workbench_id: &str,
        revision: u64,
    ) -> Result<Response, Response> {
        let index = context.index();
        let download = std::mem::take(&mut self.download);
        let size = std::mem::take(&mut self.size);
        let requested = self.page.take().unwrap_or_default();
        if download && self == Self::default() {
            return Ok(export(context, None, store));
        }
        let key = context.key;
        let total = context
            .snapshot
            .pattern(key)
            .expect("validated pattern")
            .exact_total as usize;
        let first = index
            .at_rank(key, 0, FIRST_PAGE)
            .await
            .map_err(server_error)?;
        let projection = PatternDetailProjection::new(
            context.batch(&first).await?,
            &context.snapshot.sections,
            key,
        );
        let dimensions = HitDimensions::new(&projection.variations, &projection.sections);
        let (rows, page, total) = if self == Self::default() {
            let page = requested.min(total.saturating_sub(1) / size);
            (
                index
                    .at_rank(key, (page * size) as u64, size)
                    .await
                    .map_err(server_error)?,
                page,
                total,
            )
        } else {
            let ranking = self.ranking(&context, &dimensions, store).await?;
            if download {
                return Ok(export(context, Some(ranking), store));
            }
            let result = ranking
                .lock()
                .await
                .page(index, requested.saturating_mul(size) as u64, size)
                .await
                .map_err(server_error)?;
            (
                result.rows,
                result.start as usize / size,
                result.matches_total as usize,
            )
        };
        let mut hits = dimensions.project(context.batch(&rows).await?);
        let refs = rows.iter().map(|row| &row.reference).collect::<Vec<_>>();
        let overlaps = super::super::overlaps::inspect(
            store,
            &context.ready,
            Arc::clone(&context.snapshot),
            key,
            &refs,
        )
        .await?;
        for (hit, overlap) in hits.iter_mut().zip(overlaps) {
            hit.has_overlaps = !overlap.is_empty();
        }
        Ok(crate::handlers::render_or_500(Page {
            rows: &hits.iter().collect::<Vec<_>>(),
            sections: projection.has_hit_sections,
            total,
            page,
            workbench_id,
            revision,
            pattern_key: key.index(),
            lang: context.ready.language(),
        }))
    }
    pub(super) fn render(
        self,
        rows: &Rows,
        workbench_id: &str,
        revision: u64,
        pattern_key: usize,
        lang: &str,
    ) -> Response {
        let hits = self.select(&rows.hits);
        let total = hits.len();
        let page = self
            .page
            .unwrap_or_default()
            .min(total.saturating_sub(1) / self.size);
        let start = page * self.size;
        crate::handlers::render_or_500(Page {
            rows: &hits[start..total.min(start + self.size)],
            sections: rows.has_sections,
            total,
            page,
            workbench_id,
            revision,
            pattern_key,
            lang,
        })
    }
}

#[derive(Serialize)]
struct ConcordanceRow<'a> {
    pattern: &'a str,
    left: &'a str,
    r#match: &'a str,
    right: &'a str,
    sections: &'a [String],
    #[serde(flatten)]
    occurrence: &'a ResultOccurrence,
}

struct Export {
    context: Context,
    ranking: Option<Ranking>,
    coordinators: Arc<crate::coordinator::CoordinatorRegistry>,
    next: Option<u64>,
}

impl Export {
    async fn chunk(mut self) -> std::io::Result<Option<(Vec<u8>, Self)>> {
        use std::io::Error;
        const BATCH: usize = 64;
        let Some(start) = self.next else {
            return Ok(None);
        };
        let _permit = self.coordinators.acquire_reading_permit().await;
        let context = &self.context;
        let index = context.index();
        let rows = if let Some(ranking) = &mut self.ranking {
            let page = ranking
                .lock()
                .await
                .page(index, start, BATCH)
                .await
                .map_err(Error::other)?;
            self.next = page.next;
            page.rows
        } else {
            let batch = index
                .scan_after(context.key, None, start as i64 - 1, BATCH)
                .await
                .map_err(Error::other)?;
            self.next = batch.last().map(|last| last.sequence + 1);
            batch
        };
        if rows.is_empty() {
            return Ok(None);
        }
        let hits = context
            .batch(&rows)
            .await
            .map_err(|_| Error::other("cannot read concordance"))?;
        let pattern = &context
            .snapshot
            .pattern(context.key)
            .expect("validated pattern")
            .name;
        let mut bytes = Vec::new();
        for (hit, occurrence) in hits.iter().zip(&rows) {
            serde_json::to_writer(
                &mut bytes,
                &ConcordanceRow {
                    pattern,
                    left: &hit.left,
                    r#match: &hit.key,
                    right: &hit.right,
                    sections: &hit.section_labels,
                    occurrence,
                },
            )?;
            bytes.push(b'\n');
        }
        Ok(Some((bytes, self)))
    }
}

fn export(
    context: Context,
    ranking: Option<Ranking>,
    store: &crate::state::RequestStore,
) -> Response {
    let export = Export {
        context,
        ranking,
        coordinators: Arc::clone(&store.coordinators),
        next: Some(0),
    };
    (
        [
            (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=concordance.jsonl",
            ),
        ],
        axum::body::Body::from_stream(futures::stream::try_unfold(export, Export::chunk)),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_order_matches_the_local_concordance_for_ties_sections_and_graphemes() {
        let hit = |ordinal, labels: &[&str], key: &str, left: &str, right: &str| ProjectedHit {
            reference_ordinal: ordinal,
            left: left.into(),
            key: key.into(),
            right: right.into(),
            section_labels: labels.iter().map(ToString::to_string).collect(),
            section_indices: Box::default(),
            variation_index: 0,
            has_overlaps: false,
            in_chain: false,
        };
        let rows = [
            hit(0, &["results", "methods"], "いう", "あい", "う"),
            hit(1, &["introduction"], "あう", "いあ", "い"),
            hit(2, &[], "いう", "あい", "あ"),
        ];
        let order = |rows: &[ProjectedHit], field, descending| {
            Query {
                sort: Some(field),
                descending,
                ..Default::default()
            }
            .select(rows)
            .iter()
            .map(|h| h.reference_ordinal)
            .collect::<Vec<_>>()
        };
        assert_eq!(order(&rows, Order::Section, false), [1, 0, 2]);
        assert_eq!(order(&rows, Order::Section, true), [0, 1, 2]);
        assert_eq!(order(&rows, Order::Match, true), [0, 2, 1]);
        assert_eq!(order(&rows, Order::Left, false), [1, 0, 2]);
        assert_eq!(order(&rows, Order::Right, false), [2, 1, 0]);
        let combining = [
            hit(0, &[], "", "xが", ""),
            hit(1, &[], "", "xか\u{3099}", ""),
        ];
        for descending in [true, false] {
            assert_eq!(order(&combining, Order::Left, descending), [0, 1]);
        }
    }
}
