use std::sync::{Arc, Mutex, Weak};

use axum::response::Response;
use serde::Deserialize;
use unicode_segmentation::UnicodeSegmentation;

use crate::pattern_detail::{FIRST_PAGE, ProjectedHit};
use crate::snapshot::{CompletedSnapshot, PatternKey};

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

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Order {
    Match,
    Left,
    Right,
    Section,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct Query {
    pub page: Option<usize>,
    pub size: usize,
    q: String,
    surface: Option<usize>,
    section: Option<String>,
    chained: Option<bool>,
    sort: Option<Order>,
    descending: bool,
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

impl Query {
    fn select<'a>(&self, rows: &'a [ProjectedHit]) -> Vec<&'a ProjectedHit> {
        let query = self.q.trim().to_lowercase();
        let mut hits = rows
            .iter()
            .filter(|hit| {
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
                            .contains(&query))
            })
            .collect::<Vec<_>>();
        if let Some(sort) = &self.sort {
            let collator = icu_collator::Collator::try_new(
                icu_locale::locale!("ja").into(),
                Default::default(),
            )
            .expect("compiled Japanese collation data");
            let key = |hit: &&ProjectedHit| {
                let text = match sort {
                    Order::Match => hit.key.clone(),
                    Order::Right => hit.right.clone(),
                    Order::Left => hit.left.graphemes(true).rev().collect(),
                    Order::Section => {
                        let mut labels = hit.section_labels.to_vec();
                        labels.sort_by(|a, b| collator.compare(a, b));
                        labels.join(" / ")
                    }
                };
                let mut key = Vec::new();
                let Ok(()) = collator.write_sort_key_to(&text, &mut key);
                (*sort == Order::Section && text.is_empty(), key)
            };
            if self.descending {
                hits.sort_by_cached_key(|hit| {
                    let (missing, key) = key(hit);
                    (missing, std::cmp::Reverse(key))
                });
            } else {
                hits.sort_by_cached_key(key);
            }
        } else if self.descending {
            hits.reverse();
        }
        hits
    }

    pub fn render(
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
