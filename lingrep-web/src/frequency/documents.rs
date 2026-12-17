use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::ops::Range;
use std::os::unix::fs::FileExt;
use std::sync::Arc;

use lingrep_core::corpus::{Metadata, metadata_from_json};
use lingrep_core::spill::{SortedRunCounts, TempBudget, TempReservation};
use tempfile::NamedTempFile;

use super::SPILL_POLICY;

pub(super) struct Documents {
    data: NamedTempFile,
    index: NamedTempFile,
    _reservation: TempReservation,
}

pub(super) struct Writer {
    data: NamedTempFile,
    positions: SortedRunCounts<(u64, u64, u64, u64, u64)>,
    reservation: TempReservation,
}

impl Writer {
    pub(super) fn new(budget: Arc<TempBudget>) -> io::Result<Self> {
        Ok(Self {
            data: NamedTempFile::new()?,
            positions: SortedRunCounts::with_policy(SPILL_POLICY, Arc::clone(&budget))?,
            reservation: budget.reserve(0)?,
        })
    }

    pub(super) fn push(
        &mut self,
        id: u64,
        sentences: Range<u64>,
        metadata: &Metadata,
    ) -> io::Result<()> {
        let object = metadata
            .iter()
            .map(|(key, value)| (key.clone(), value.to_json()))
            .collect::<serde_json::Map<_, _>>();
        let bytes = serde_json::to_vec(&object)?;
        let offset = self.data.as_file_mut().stream_position()?;
        self.reservation.grow(bytes.len() as u64)?;
        self.data.write_all(&bytes)?;
        self.positions.add(
            (
                id,
                offset,
                bytes.len() as u64,
                sentences.start,
                sentences.end,
            ),
            1,
        )
    }

    pub(super) fn finish(mut self) -> io::Result<Documents> {
        let index = NamedTempFile::new()?;
        let mut writer = BufWriter::new(index.as_file());
        let mut rows = self.positions.into_sorted_drain()?;
        let mut previous = None;
        while let Some(((id, offset, len, first, end), count)) = rows.next_entry()? {
            if previous == Some(id) || count != 1 {
                return Err(io::Error::other("duplicate document metadata ID"));
            }
            previous = Some(id);
            self.reservation.grow(INDEX_RECORD as u64)?;
            for value in [id, offset, len, first, end] {
                writer.write_all(&value.to_le_bytes())?;
            }
        }
        writer.flush()?;
        drop(writer);
        Ok(Documents {
            data: self.data,
            index,
            _reservation: self.reservation,
        })
    }
}

const INDEX_RECORD: usize = 40;

struct FromStart<'a> {
    file: &'a File,
    offset: u64,
}

impl Read for FromStart<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read_at(buffer, self.offset)?;
        self.offset += read as u64;
        Ok(read)
    }
}

/// Reads the documents through the descriptors that [`Documents`] holds, so
/// reads succeed after the spool files' paths are unlinked.
pub(super) struct Reader<'a> {
    data: &'a File,
    index: BufReader<FromStart<'a>>,
}

impl Documents {
    pub(super) fn reader(&self) -> io::Result<Reader<'_>> {
        Ok(Reader {
            data: self.data.as_file(),
            index: BufReader::new(FromStart {
                file: self.index.as_file(),
                offset: 0,
            }),
        })
    }
}

impl Reader<'_> {
    fn position(&mut self) -> io::Result<Option<[u64; 5]>> {
        let mut bytes = [0u8; INDEX_RECORD];
        if self.index.read(&mut bytes[..1])? == 0 {
            return Ok(None);
        }
        self.index.read_exact(&mut bytes[1..])?;
        Ok(Some(std::array::from_fn(|index| {
            u64::from_le_bytes(
                bytes[index * 8..index * 8 + 8]
                    .try_into()
                    .expect("eight bytes"),
            )
        })))
    }

    pub(super) fn check_ids(&mut self, ids: &[u64]) -> io::Result<()> {
        for wanted in ids {
            loop {
                let Some([id, ..]) = self.position()? else {
                    return Err(io::Error::other(format!(
                        "counts document {wanted}, which the corpus does not hold"
                    )));
                };
                if id < *wanted {
                    continue;
                }
                if id != *wanted {
                    return Err(io::Error::other(format!(
                        "counts document {wanted}, which the corpus does not hold"
                    )));
                }
                break;
            }
        }
        Ok(())
    }

    pub(super) fn document(&mut self, wanted: u64) -> io::Result<Metadata> {
        self.located(wanted).map(|(_, metadata)| metadata)
    }

    pub(super) fn located(&mut self, wanted: u64) -> io::Result<(Range<u64>, Metadata)> {
        loop {
            let Some([id, offset, len, first, end]) = self.position()? else {
                return Err(io::Error::other(format!(
                    "counts document {wanted}, which the corpus does not hold"
                )));
            };
            if id < wanted {
                continue;
            }
            if id != wanted {
                return Err(io::Error::other(format!(
                    "counts document {wanted}, which the corpus does not hold"
                )));
            }
            let mut bytes = vec![0; usize::try_from(len).map_err(io::Error::other)?];
            self.data.read_exact_at(&mut bytes, offset)?;
            let metadata =
                metadata_from_json(serde_json::from_slice(&bytes)?, "stored document metadata")?;
            return Ok((first..end, metadata));
        }
    }

    pub(super) fn next(&mut self) -> io::Result<Option<Metadata>> {
        let Some([_, offset, len, ..]) = self.position()? else {
            return Ok(None);
        };
        let mut bytes = vec![0; usize::try_from(len).map_err(io::Error::other)?];
        self.data.read_exact_at(&mut bytes, offset)?;
        metadata_from_json(serde_json::from_slice(&bytes)?, "stored document metadata").map(Some)
    }
}

/// A count table's documents by position: each one's corpus sentence range,
/// and for each key the slots of its values, numbered per key in ascending
/// value order. Every lookup is a positioned read of fixed-width records.
pub(super) struct TableDocuments {
    documents: usize,
    ranges: NamedTempFile,
    values: NamedTempFile,
    value_index: NamedTempFile,
    numbers: NamedTempFile,
    offsets: NamedTempFile,
    slots: NamedTempFile,
    keys: Vec<KeySlots>,
    _reservation: TempReservation,
}

/// The slot stored after a list value's slots; a scalar value has none.
const LIST: u32 = u32::MAX;

/// One key's value slots for a contiguous range of table documents, indexed from zero.
pub(super) struct SlotColumn {
    offsets: Vec<u64>,
    slots: Vec<u32>,
}

impl SlotColumn {
    /// The stored slots of the document at `position`: its value slots,
    /// then `LIST` for a list value.
    pub(super) fn stored(&self, position: usize) -> &[u32] {
        &self.slots[self.offsets[position] as usize..self.offsets[position + 1] as usize]
    }

    /// The slots of the values of the document at `position`, ascending;
    /// empty for a document without a value.
    pub(super) fn slots(&self, position: usize) -> &[u32] {
        match self.stored(position) {
            [values @ .., LIST] => values,
            values => values,
        }
    }

    pub(super) fn rows(&self) -> impl Iterator<Item = &[u32]> {
        (0..self.offsets.len() - 1).map(|position| self.slots(position))
    }

    /// The value of the document at `position` as `--where` compares it:
    /// absent, or whether it is a list and the slots of its distinct values,
    /// ascending.
    pub(super) fn value(&self, position: usize) -> Option<(bool, &[u32])> {
        match self.stored(position) {
            [] => None,
            [values @ .., LIST] => Some((true, values)),
            [value] => Some((false, std::slice::from_ref(value))),
            _ => None,
        }
    }
}

struct KeySlots {
    name: String,
    first_value: u64,
    values: u32,
}

struct Spool {
    file: NamedTempFile,
    writer: BufWriter<File>,
}

impl Spool {
    fn new() -> io::Result<Self> {
        let file = NamedTempFile::new()?;
        let writer = BufWriter::new(file.reopen()?);
        Ok(Self { file, writer })
    }

    fn write(&mut self, reservation: &mut TempReservation, bytes: &[u8]) -> io::Result<()> {
        reservation.grow(bytes.len() as u64)?;
        self.writer.write_all(bytes)
    }

    fn finish(mut self) -> io::Result<NamedTempFile> {
        self.writer.flush()?;
        Ok(self.file)
    }
}

fn read_pair(file: &NamedTempFile, record: u64) -> io::Result<[u64; 2]> {
    let mut bytes = [0u8; 16];
    file.as_file().read_exact_at(&mut bytes, record * 16)?;
    let (pair, _) = bytes.as_chunks::<8>();
    Ok([u64::from_le_bytes(pair[0]), u64::from_le_bytes(pair[1])])
}

impl TableDocuments {
    /// Reads the documents `ids`, ascending, from `reader` and numbers the
    /// scalar values of each of `keys` as `value_texts` renders them: `None`
    /// for a document without the key, else whether its value is a list and
    /// the texts.
    pub(super) fn build(
        reader: &mut Reader<'_>,
        ids: &[u64],
        keys: &[String],
        value_texts: impl Fn(&Metadata, &str) -> Option<(bool, Vec<String>)>,
        budget: &Arc<TempBudget>,
    ) -> io::Result<Self> {
        let too_many = || io::Error::other("more than 2^32 keys or values");
        let mut reservation = budget.reserve(0)?;
        let mut ranges = Spool::new()?;
        let mut held = SortedRunCounts::with_policy(SPILL_POLICY, Arc::clone(budget))?;
        let mut numbered = SortedRunCounts::with_policy(SPILL_POLICY, Arc::clone(budget))?;
        for (position, id) in ids.iter().enumerate() {
            let (sentences, metadata) = reader.located(*id)?;
            for bound in [sentences.start, sentences.end] {
                ranges.write(&mut reservation, &bound.to_le_bytes())?;
            }
            for (key, name) in keys.iter().enumerate() {
                let key = u32::try_from(key).map_err(|_| too_many())?;
                let Some((list, texts)) = value_texts(&metadata, name) else {
                    continue;
                };
                if list {
                    numbered.add((key, position as u64, LIST), 1)?;
                }
                for text in texts {
                    held.add((key, text, position as u64), 1)?;
                }
            }
        }
        let mut values = Spool::new()?;
        let mut value_index = Spool::new()?;
        let mut numbers = Spool::new()?;
        let mut key_slots = keys
            .iter()
            .map(|name| KeySlots {
                name: name.clone(),
                first_value: 0,
                values: 0,
            })
            .collect::<Vec<_>>();
        let (mut written, mut stored) = (0u64, 0u64);
        let mut previous: Option<(u32, String)> = None;
        let mut held = held.into_sorted_drain()?;
        while let Some(((key, text, position), _)) = held.next_entry()? {
            if previous
                .as_ref()
                .is_none_or(|(last, value)| *last != key || *value != text)
            {
                let slots = &mut key_slots[key as usize];
                if slots.values == 0 {
                    slots.first_value = written;
                }
                slots.values = slots
                    .values
                    .checked_add(1)
                    .filter(|values| *values < LIST)
                    .ok_or_else(too_many)?;
                values.write(&mut reservation, text.as_bytes())?;
                for field in [stored, text.len() as u64] {
                    value_index.write(&mut reservation, &field.to_le_bytes())?;
                }
                let number = text
                    .parse::<f64>()
                    .ok()
                    .filter(|number| number.is_finite())
                    .unwrap_or(f64::NAN);
                numbers.write(&mut reservation, &number.to_le_bytes())?;
                stored += text.len() as u64;
                written += 1;
                previous = Some((key, text));
            }
            numbered.add((key, position, key_slots[key as usize].values - 1), 1)?;
        }
        drop(held);
        let per_key = ids.len() as u64 + 1;
        let mut offsets = Spool::new()?;
        let mut slots = Spool::new()?;
        let (mut entries, mut total) = (0u64, 0u64);
        let mut numbered = numbered.into_sorted_drain()?;
        while let Some(((key, position, slot), _)) = numbered.next_entry()? {
            while entries <= u64::from(key) * per_key + position {
                offsets.write(&mut reservation, &total.to_le_bytes())?;
                entries += 1;
            }
            slots.write(&mut reservation, &slot.to_le_bytes())?;
            total += 1;
        }
        while entries < keys.len() as u64 * per_key {
            offsets.write(&mut reservation, &total.to_le_bytes())?;
            entries += 1;
        }
        Ok(Self {
            documents: ids.len(),
            ranges: ranges.finish()?,
            values: values.finish()?,
            value_index: value_index.finish()?,
            numbers: numbers.finish()?,
            offsets: offsets.finish()?,
            slots: slots.finish()?,
            keys: key_slots,
            _reservation: reservation,
        })
    }

    /// The corpus sentences of the document at `position`.
    pub(super) fn sentences(&self, position: usize) -> io::Result<Range<u64>> {
        let [start, end] = read_pair(&self.ranges, position as u64)?;
        Ok(start..end)
    }

    pub(super) fn key(&self, name: &str) -> Option<usize> {
        self.keys.iter().position(|key| key.name == name)
    }

    pub(super) fn value_count(&self, key: usize) -> u32 {
        self.keys[key].values
    }

    /// Keep at most 1,024 document fields in a batch, or one row for wider queries.
    pub(super) fn slot_ranges(&self, fields: usize) -> impl Iterator<Item = Range<usize>> {
        let rows = (1024 / fields.max(1)).max(1);
        (0..self.documents)
            .step_by(rows)
            .map(move |start| start..(start + rows).min(self.documents))
    }

    fn slot_offsets(&self, key: usize, positions: &Range<usize>) -> io::Result<Vec<u64>> {
        let per_key = self.documents as u64 + 1;
        let start = key as u64 * per_key + positions.start as u64;
        let mut bytes = vec![0u8; positions.len() * 8 + 8];
        self.offsets
            .as_file()
            .read_exact_at(&mut bytes, start * 8)?;
        Ok(bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|offset| u64::from_le_bytes(*offset))
            .collect())
    }

    /// An empty list stores the LIST marker. Only an absent field has no slots.
    pub(super) fn missing_positions(
        &self,
        key: usize,
        positions: Range<usize>,
    ) -> io::Result<impl Iterator<Item = usize>> {
        let offsets = self.slot_offsets(key, &positions)?;
        Ok(positions
            .enumerate()
            .filter_map(move |(i, position)| (offsets[i] == offsets[i + 1]).then_some(position)))
    }

    pub(super) fn slot_window(
        &self,
        key: usize,
        positions: Range<usize>,
    ) -> io::Result<SlotColumn> {
        let offsets = self.slot_offsets(key, &positions)?;
        let first = offsets[0];
        let length = usize::try_from(offsets[positions.len()] - first).map_err(io::Error::other)?;
        let mut bytes = vec![0u8; length * 4];
        self.slots.as_file().read_exact_at(&mut bytes, first * 4)?;
        let slots = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|slot| u32::from_le_bytes(*slot))
            .collect();
        Ok(SlotColumn {
            offsets: offsets.into_iter().map(|offset| offset - first).collect(),
            slots,
        })
    }

    /// Each value of key `key` read as a finite number, else NaN, by slot.
    pub(super) fn numbers(&self, key: usize) -> io::Result<Vec<f64>> {
        let slots = &self.keys[key];
        let mut bytes = vec![0u8; slots.values as usize * 8];
        self.numbers
            .as_file()
            .read_exact_at(&mut bytes, slots.first_value * 8)?;
        Ok(bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|number| f64::from_le_bytes(*number))
            .collect())
    }

    /// The text of slot `slot` of key `key`.
    pub(super) fn value(&self, key: usize, slot: u32) -> io::Result<String> {
        let slots = &self.keys[key];
        if slot >= slots.values {
            return Err(io::Error::other("value slot out of range"));
        }
        let [offset, length] = read_pair(&self.value_index, slots.first_value + u64::from(slot))?;
        let mut bytes = vec![0u8; usize::try_from(length).map_err(io::Error::other)?];
        self.values.as_file().read_exact_at(&mut bytes, offset)?;
        String::from_utf8(bytes).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators;

    #[hegel::test(test_cases = 40, derandomize = true)]
    fn indexed_metadata_round_trips_in_document_id_order(tc: hegel::TestCase) {
        let generated = tc.draw(generators::vecs(generators::integers::<u64>()).max_size(30));
        let expected = generated.into_iter().map(|id| {
            let text = tc.draw(generators::text());
            let text = text.chars().take(4096).collect::<String>();
            let value = serde_json::json!({"string":text,"number":id,"bool":id%2==0,"list":[text,true,id],"empty":[],"opaque":{"x":null}});
            (id, metadata_from_json(value, "test metadata").expect("metadata"))
        }).collect::<std::collections::BTreeMap<_, _>>();
        let budget = Arc::new(TempBudget::new(64 * 1024 * 1024));
        let mut writer = Writer::new(Arc::clone(&budget)).expect("writer");
        writer.positions = SortedRunCounts::with_policy(
            lingrep_core::spill::SpillPolicy {
                max_pending_keys: 2,
                max_pending_bytes: 1024,
                merge_fan_in: 2,
            },
            Arc::clone(&budget),
        )
        .expect("spill sorter");
        for (id, metadata) in expected.iter().rev() {
            writer.push(*id, 0..*id % 7, metadata).expect("write");
        }
        let store = writer.finish().expect("store");
        let mut first = store.reader().expect("first reader");
        let mut second = store.reader().expect("second reader");
        for (id, metadata) in &expected {
            assert_eq!(
                first.located(*id).expect("first document"),
                (0..*id % 7, metadata.clone())
            );
            assert_eq!(&second.document(*id).expect("second document"), metadata);
        }
        assert!(first.next().expect("end").is_none());
    }

    #[hegel::test(test_cases = 60, derandomize = true)]
    fn table_documents_number_each_keys_values_in_ascending_order(tc: hegel::TestCase) {
        let documents = tc.draw(generators::integers::<usize>().max_value(12));
        let names = ["a", "b", "c"];
        let drawn = (0..documents)
            .map(|_| {
                names
                    .iter()
                    .map(|_| {
                        let shape = tc.draw(generators::integers::<u8>().max_value(2));
                        let texts = tc.draw(
                            generators::vecs(generators::sampled_from(vec![
                                "x", "y", "z", "", "7", "-2.5",
                            ]))
                            .min_size(usize::from(shape == 1))
                            .max_size(if shape == 1 { 1 } else { 3 }),
                        );
                        (shape > 0).then_some((shape == 2, texts))
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let budget = Arc::new(TempBudget::new(64 * 1024 * 1024));
        let mut writer = Writer::new(Arc::clone(&budget)).expect("writer");
        let ids = (0..documents as u64).map(|id| id * 3).collect::<Vec<_>>();
        for (id, values) in ids.iter().zip(&drawn) {
            let object = names
                .iter()
                .zip(values)
                .filter_map(|(name, value)| {
                    let (list, texts) = value.as_ref()?;
                    let json = if *list {
                        serde_json::json!(texts)
                    } else {
                        serde_json::json!(texts[0])
                    };
                    Some(((*name).to_owned(), json))
                })
                .collect::<serde_json::Map<_, _>>();
            let metadata = metadata_from_json(serde_json::Value::Object(object), "test metadata")
                .expect("metadata");
            writer.push(*id, *id..*id + 2, &metadata).expect("write");
        }
        let store = writer.finish().expect("store");
        let keys = names.map(str::to_owned);
        let table = TableDocuments::build(
            &mut store.reader().expect("reader"),
            &ids,
            &keys[..2],
            |metadata, key| {
                let value = metadata.iter().find(|(name, _)| name == key)?.1.to_json();
                Some(match value {
                    serde_json::Value::Array(values) => (
                        true,
                        values
                            .iter()
                            .filter_map(|value| value.as_str().map(str::to_owned))
                            .collect(),
                    ),
                    serde_json::Value::String(text) => (false, vec![text]),
                    _ => return None,
                })
            },
            &budget,
        )
        .expect("table documents");
        assert_eq!(table.key("c"), None);
        for (key, name) in keys[..2].iter().enumerate() {
            assert_eq!(table.key(name), Some(key));
            let vocabulary = drawn
                .iter()
                .flat_map(|values| {
                    values[key]
                        .iter()
                        .flat_map(|(_, texts)| texts.iter().copied())
                })
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            assert_eq!(table.value_count(key) as usize, vocabulary.len());
            for (slot, value) in vocabulary.iter().enumerate() {
                assert_eq!(table.value(key, slot as u32).expect("value"), *value);
            }
            let numbers = table.numbers(key).expect("numbers");
            assert_eq!(numbers.len(), vocabulary.len());
            for (number, value) in numbers.iter().zip(&vocabulary) {
                match value.parse::<f64>() {
                    Ok(parsed) => assert_eq!(*number, parsed),
                    Err(_) => assert!(number.is_nan()),
                }
            }
            let start = tc.draw(generators::integers::<usize>().max_value(documents));
            assert_eq!(
                table
                    .missing_positions(key, start..documents)
                    .expect("presence")
                    .collect::<Vec<_>>(),
                (start..documents)
                    .filter(|&position| drawn[position][key].is_none())
                    .collect::<Vec<_>>()
            );
            let slots = table.slot_window(key, 0..documents).expect("slot column");
            for (position, values) in drawn.iter().enumerate() {
                let texts = values[key].as_ref().map_or(&[][..], |(_, texts)| texts);
                let mut expected = texts
                    .iter()
                    .map(|value| vocabulary.binary_search(value).expect("listed") as u32)
                    .collect::<Vec<_>>();
                expected.sort_unstable();
                expected.dedup();
                assert_eq!(slots.slots(position), expected);
                let single = table
                    .slot_window(key, position..position + 1)
                    .expect("one document");
                assert_eq!(single.rows().collect::<Vec<_>>(), [expected.as_slice()]);
                assert_eq!(
                    slots.value(position),
                    values[key]
                        .as_ref()
                        .map(|(list, _)| (*list, expected.as_slice()))
                );
            }
        }
        for (position, id) in ids.iter().enumerate() {
            assert_eq!(table.sentences(position).expect("sentences"), *id..*id + 2);
        }
        let held = budget.used_bytes();
        drop(table);
        assert!(budget.used_bytes() < held || documents == 0);
    }

    #[test]
    fn a_reader_reads_documents_whose_spool_paths_were_unlinked() {
        let budget = Arc::new(TempBudget::new(1_000_000));
        let mut writer = Writer::new(Arc::clone(&budget)).expect("writer");
        let metadata = |genre: &str| {
            metadata_from_json(serde_json::json!({ "genre": genre }), "test metadata")
                .expect("metadata")
        };
        writer.push(1, 0..2, &metadata("essay")).expect("write");
        writer.push(2, 2..5, &metadata("novel")).expect("write");
        let store = writer.finish().expect("store");
        for spool in [&store.data, &store.index] {
            std::fs::remove_file(spool.path()).expect("unlink");
        }

        let mut located = store.reader().expect("reader");
        assert_eq!(
            located.located(2).expect("document"),
            (2..5, metadata("novel"))
        );
        let mut sequential = store.reader().expect("reader");
        assert_eq!(sequential.next().expect("first"), Some(metadata("essay")));
        assert_eq!(sequential.next().expect("second"), Some(metadata("novel")));
        assert_eq!(sequential.next().expect("end"), None);
    }

    #[test]
    fn document_membership_accepts_sparse_subsets_and_rejects_absent_ids() {
        let budget = Arc::new(TempBudget::new(1_000_000));
        let mut writer = Writer::new(budget).expect("writer");
        let empty: Metadata = Box::new([]);
        writer.push(3, 0..1, &empty).expect("write");
        writer.push(100, 1..2, &empty).expect("write");
        let store = writer.finish().expect("store");
        for ids in [&[][..], &[3][..], &[100][..], &[3, 100][..]] {
            store
                .reader()
                .expect("reader")
                .check_ids(ids)
                .expect("member");
        }
        for id in [0, 1, 4, 99, 101, u64::MAX] {
            let error = store
                .reader()
                .expect("reader")
                .check_ids(&[id])
                .expect_err("absent");
            assert!(error.to_string().contains(&id.to_string()));
        }
    }

    #[test]
    fn temporary_metadata_is_removed_and_its_budget_released() {
        let budget = Arc::new(TempBudget::new(1_000_000));
        let empty: Metadata = Box::new([]);
        let mut writer = Writer::new(Arc::clone(&budget)).expect("writer");
        writer.push(8, 0..1, &empty).expect("write");
        let store = writer.finish().expect("store");
        let paths = [store.data.path().to_owned(), store.index.path().to_owned()];
        assert!(budget.used_bytes() > 0);
        drop(store);
        assert_eq!(budget.used_bytes(), 0);
        assert!(paths.iter().all(|path| !path.exists()));
        let mut duplicate = Writer::new(Arc::clone(&budget)).expect("writer");
        duplicate.push(8, 0..1, &empty).expect("write");
        duplicate.push(8, 0..1, &empty).expect("write");
        assert!(duplicate.finish().is_err());
        assert_eq!(budget.used_bytes(), 0);
        let small = Arc::new(TempBudget::new(1));
        assert!(
            Writer::new(Arc::clone(&small))
                .expect("writer")
                .push(0, 0..1, &empty)
                .is_err()
        );
        assert_eq!(small.used_bytes(), 0);
    }
}
