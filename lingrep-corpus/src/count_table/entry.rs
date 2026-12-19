use super::{CountTable, CountTableError, EntryId};

/// An index into this table's document IDs, distinct from a corpus document ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentPosition(pub u32);

impl DocumentPosition {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentCount {
    pub position: DocumentPosition,
    pub occurrences: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SentenceCount {
    pub ordinal: u64,
    pub occurrences: u64,
}

#[derive(Debug)]
pub struct DocumentOccurrences {
    pub document_id: u64,
    pub occurrences: u64,
    pub sentences: std::ops::Range<u64>,
}

/// Parallel columns of one entry, borrowed from the same offset range.
#[derive(Clone, Copy)]
pub struct EntrySentences<'a> {
    sentences: &'a [u32],
    counts: &'a [u32],
}

impl CountTable {
    /// Counts in ascending table position. Iterator clones share both mapped columns.
    pub fn entry_document_counts(
        &self,
        entry: u32,
    ) -> Result<impl ExactSizeIterator<Item = DocumentCount> + Clone + '_, CountTableError> {
        self.document_counts(EntryId(entry))
    }

    pub(super) fn document_counts(
        &self,
        entry: EntryId,
    ) -> Result<impl ExactSizeIterator<Item = DocumentCount> + Clone + '_, CountTableError> {
        let (positions, counts) = self.entry_documents(entry.0)?;
        Ok(positions
            .iter()
            .zip(counts)
            .map(|(&position, &occurrences)| DocumentCount {
                position: DocumentPosition(position),
                occurrences,
            }))
    }

    pub fn entry_sentence_counts(&self, entry: u32) -> Result<EntrySentences<'_>, CountTableError> {
        let (sentences, counts) = self.entry_sentences(entry)?;
        Ok(EntrySentences { sentences, counts })
    }
}

impl EntrySentences<'_> {
    /// Selects the sentences covering `page` of occurrences in corpus order.
    ///
    /// Returns the covering sentences and the number of leading occurrences to
    /// skip in the first sentence. Callers must supply `documents` in ascending
    /// sentence order.
    pub fn page(
        self,
        documents: impl IntoIterator<Item = DocumentOccurrences>,
        page: std::ops::Range<u64>,
    ) -> Result<(Vec<SentenceCount>, u64), String> {
        if page.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let Self { sentences, counts } = self;
        let mut before = 0u64;
        let mut skip = 0u64;
        let mut listed = Vec::new();
        for DocumentOccurrences {
            document_id: id,
            occurrences: count,
            sentences: range,
        } in documents
        {
            if before.saturating_add(count) <= page.start {
                before += count;
                continue;
            }
            if before >= page.end {
                break;
            }
            let first = sentences.partition_point(|sentence| u64::from(*sentence) < range.start);
            let last = first
                + sentences[first..].partition_point(|sentence| u64::from(*sentence) < range.end);
            let recorded = counts[first..last]
                .iter()
                .map(|count| u64::from(*count))
                .sum::<u64>();
            if recorded != count {
                return Err(format!(
                    "document {id} records {recorded} occurrences of the entry in its sentences, but the table counts {count}"
                ));
            }
            for (sentence, count) in sentences[first..last].iter().zip(&counts[first..last]) {
                let count = u64::from(*count);
                if before + count <= page.start {
                    before += count;
                    continue;
                }
                if before >= page.end {
                    break;
                }
                if listed.is_empty() {
                    skip = page.start - before;
                }
                listed.push(SentenceCount {
                    ordinal: u64::from(*sentence),
                    occurrences: count,
                });
                before += count;
            }
        }
        Ok((listed, skip))
    }
}

#[cfg(test)]
mod tests {
    use super::{DocumentOccurrences, EntrySentences};
    use hegel::generators;

    #[hegel::test(test_cases = 300, derandomize = true)]
    fn a_page_lists_exactly_the_sentences_holding_its_occurrences(tc: hegel::TestCase) {
        let shapes = tc.draw(
            generators::vecs(
                generators::vecs(generators::integers::<u32>().min_value(1).max_value(3))
                    .min_size(1)
                    .max_size(4),
            )
            .max_size(5),
        );
        let (mut sentences, mut counts, mut documents, mut occurrences) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (index, shape) in shapes.iter().enumerate() {
            let start = 10 * index as u64;
            for (offset, count) in shape.iter().enumerate() {
                let sentence = start + offset as u64;
                sentences.push(sentence as u32);
                counts.push(*count);
                occurrences.extend(std::iter::repeat_n(sentence, *count as usize));
            }
            let count = shape.iter().map(|count| u64::from(*count)).sum();
            documents.push(DocumentOccurrences {
                document_id: index as u64,
                occurrences: count,
                sentences: start..start + 10,
            });
        }
        let start = tc.draw(generators::integers::<u64>().max_value(occurrences.len() as u64 + 2));
        let length = tc.draw(generators::integers::<u64>().max_value(6));
        let (listed, skip) = EntrySentences {
            sentences: &sentences,
            counts: &counts,
        }
        .page(documents, start..start + length)
        .expect("consistent counts");
        let shown = occurrences
            .iter()
            .skip(start as usize)
            .take(length as usize)
            .copied()
            .collect::<Vec<_>>();
        let mut expected = shown.clone();
        expected.dedup();
        assert_eq!(
            listed.iter().map(|row| row.ordinal).collect::<Vec<_>>(),
            expected
        );
        for row in &listed {
            assert_eq!(
                row.occurrences,
                occurrences
                    .iter()
                    .filter(|held| **held == row.ordinal)
                    .count() as u64
            );
        }
        let held = listed
            .iter()
            .flat_map(|row| std::iter::repeat_n(row.ordinal, row.occurrences as usize))
            .skip(skip as usize)
            .take(length as usize)
            .collect::<Vec<_>>();
        assert_eq!(held, shown);
    }

    #[test]
    fn page_returns_error_when_sentence_counts_differ_from_document_count() {
        let error = EntrySentences {
            sentences: &[1, 2],
            counts: &[1, 1],
        }
        .page(
            [DocumentOccurrences {
                document_id: 7,
                occurrences: 3,
                sentences: 0..10,
            }],
            0..50,
        )
        .expect_err("mismatch");
        assert_eq!(
            error,
            "document 7 records 2 occurrences of the entry in its sentences, but the table counts 3"
        );
    }
}
