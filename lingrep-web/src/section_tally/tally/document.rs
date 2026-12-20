use super::{SectionSlot, SectionTally, SurfaceTallyBuilder};
use crate::section_tally::SectionAvailability;
use futures::{Stream, TryStreamExt};
use lingrep_core::execution::SentenceAdmission;
use std::collections::BTreeMap;
use std::sync::Arc;

type Hit = (i64, i64);

#[derive(Debug, Default)]
pub(crate) struct DocumentGroups(tokio::sync::Mutex<Option<(String, Arc<SectionAvailability>)>>);

impl DocumentGroups {
    pub(crate) async fn for_field(
        &self,
        mut source: impl Stream<Item = Result<Hit, &'static str>> + Unpin,
        provenance: &lingrep_corpus::ProvenanceView,
        snapshot: &crate::snapshot::CompletedSnapshot,
        field: &str,
    ) -> Result<Arc<SectionAvailability>, &'static str> {
        let mut cached = self.0.lock().await;
        if let Some((key, tally)) = &*cached
            && key == field
        {
            return Ok(Arc::clone(tally));
        }
        if snapshot.oversized_omissions.is_some() {
            return Err("incomplete coverage");
        }
        let mut groups = Groups::new(snapshot.patterns.len());
        let mut pages = provenance.document_metadata_pages();
        let mut hit = source.try_next().await?;
        while let Some(page) = pages.next_page().await.map_err(|_| "metadata")? {
            for row in page {
                groups
                    .observe(&mut source, &mut hit, &snapshot.admission, field, row)
                    .await?;
            }
        }
        if hit.is_some() {
            return Err("unmapped occurrence");
        }
        let tally = Arc::new(SectionAvailability::Available(groups.finish()));
        *cached = Some((field.into(), Arc::clone(&tally)));
        Ok(tally)
    }
}

struct Groups {
    columns: BTreeMap<String, Vec<u64>>,
    last: Vec<Option<i64>>,
    bytes: usize,
}

impl Groups {
    fn new(patterns: usize) -> Self {
        Self {
            columns: BTreeMap::new(),
            last: vec![None; patterns],
            bytes: 0,
        }
    }
    async fn observe(
        &mut self,
        source: &mut (impl Stream<Item = Result<Hit, &'static str>> + Unpin),
        hit: &mut Option<Hit>,
        admission: &SentenceAdmission,
        field: &str,
        row: lingrep_corpus::DocumentMetadataRow,
    ) -> Result<(), &'static str> {
        let end = row.first_sentence + row.sentence_count;
        let admitted = match admission {
            SentenceAdmission::All => row.sentence_count,
            SentenceAdmission::Documents(ids) => {
                if ids.contains(row.document_id.get()) {
                    row.sentence_count
                } else {
                    0
                }
            }
            SentenceAdmission::Sentences(ids) => {
                ids.rank(end.saturating_sub(1))
                    - row.first_sentence.checked_sub(1).map_or(0, |n| ids.rank(n))
            }
        };
        if admitted == 0 || row.sentence_count == 0 {
            return Ok(());
        }
        let mut data: serde_json::Value =
            serde_json::from_str(row.metadata_json.as_deref().unwrap_or("{}"))
                .map_err(|_| "metadata JSON")?;
        let mut labels = match data.get_mut(field) {
            Some(value) if !value.is_null() => {
                crate::provenance_view::metadata_values(value.take()).into_vec()
            }
            _ => Vec::new(),
        };
        labels.sort_unstable();
        labels.dedup();
        for label in &labels {
            if !self.columns.contains_key(label) {
                self.bytes += label.len() + 64 + 8 * (self.last.len() + 1);
                if self.bytes > 16 * 1024 * 1024 {
                    return Err("group budget");
                }
            }
            self.columns
                .entry(label.clone())
                .or_insert_with(|| vec![0; self.last.len() + 1])[0] += admitted;
        }
        while let Some((sentence, pattern)) = *hit {
            if sentence as u64 >= end {
                break;
            }
            if (sentence as u64) < row.first_sentence {
                return Err("unmapped sentence");
            }
            let pattern = usize::try_from(pattern).map_err(|_| "pattern")?;
            if self
                .last
                .get_mut(pattern)
                .ok_or("pattern")?
                .replace(sentence)
                != Some(sentence)
            {
                for label in &labels {
                    self.columns.get_mut(label).expect("registered column")[pattern + 1] += 1;
                }
            }
            *hit = source.try_next().await?;
        }
        Ok(())
    }
    fn finish(self) -> SectionTally {
        let n = self.columns.len();
        let mut counts = vec![0; n * self.last.len()];
        let mut universe = Vec::with_capacity(n);
        let mut slots = Vec::with_capacity(n);
        for (i, (label, column)) in self.columns.into_iter().enumerate() {
            slots.push(SectionSlot::Label(label));
            universe.push(column[0]);
            for (pattern, count) in column.into_iter().skip(1).enumerate() {
                counts[pattern * n + i] = count;
            }
        }
        SectionTally {
            chains: None,
            slots: slots.into(),
            counts: counts.into(),
            universe: universe.into(),
            surfaces: SurfaceTallyBuilder::new(0, 1).finish(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scoped_denominators_include_misses_and_duplicate_values_and_matches_count_once() {
        let admission = SentenceAdmission::Sentences([1, 3, 4].into_iter().collect());
        let mut groups = Groups::new(2);
        let mut source = futures::stream::iter([Ok((1, 0)), Ok((1, 1)), Ok((1, 0)), Ok((3, 1))]);
        let mut hit = source.try_next().await.unwrap();
        for (start, raw) in [(0, r#"{"ndc":["A","A","B"]}"#), (3, r#"{"ndc":"B"}"#)] {
            groups
                .observe(
                    &mut source,
                    &mut hit,
                    &admission,
                    "ndc",
                    lingrep_corpus::DocumentMetadataRow {
                        document_id: lingrep_core::corpus::DocumentId::new(start),
                        first_sentence: start,
                        sentence_count: 3,
                        metadata_json: Some(raw.into()),
                    },
                )
                .await
                .unwrap();
        }
        let tally = groups.finish();
        assert_eq!((tally.universe(0), tally.universe(1)), (1, 3));
        for (key, expected) in [[1, 1], [1, 2]].into_iter().enumerate() {
            assert_eq!(
                [0, 1].map(|i| tally.count(crate::snapshot::PatternKey::new(key).unwrap(), i)),
                expected
            );
        }
    }
}
