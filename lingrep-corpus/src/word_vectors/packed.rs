use super::{
    Chunk, Malformed, Millionths, VectorTable, VectorTableError, lines, parse_numbers, split, text,
};
use compact_str::CompactString;
use rayon::prelude::*;
use std::io::{self, Seek, Write};

const MAGIC: &[u8; 8] = b"LINGVEC2";
const HEADER_BYTES: usize = 16;
const ROWS_PER_CHUNK: usize = 1024;

pub(super) struct Layout {
    width: usize,
    matrix_end: usize,
    offsets_end: usize,
    index_end: usize,
}

pub(super) struct View<'a> {
    width: usize,
    matrix: &'a [f64],
    offsets: &'a [u32],
    index: &'a [u32],
    names: &'a [u8],
}

impl Layout {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        let layout = Self::read_header(bytes).ok_or("invalid packed vector header or length")?;
        let view = layout.view(bytes).ok_or("invalid packed vector sections")?;
        let names = std::str::from_utf8(view.names).map_err(|_| "invalid packed vector names")?;
        if view.offsets.first() != Some(&0)
            || view.offsets.last().map(|offset| *offset as usize) != Some(view.names.len())
            || !view.offsets.is_sorted()
            || view
                .offsets
                .iter()
                .any(|offset| !names.is_char_boundary(*offset as usize))
        {
            return Err("invalid packed vector name offsets");
        }
        let mut previous = None;
        for &row in view.index {
            if row as usize >= view.index.len() {
                return Err("packed vector index is out of range");
            }
            let current = (view.name(row as usize), row);
            if previous.is_some_and(|previous| previous >= current) {
                return Err("packed vector index is not ordered by name and row");
            }
            previous = Some(current);
        }
        Ok(layout)
    }

    fn read_header(bytes: &[u8]) -> Option<Self> {
        if !bytes.starts_with(MAGIC) {
            return None;
        }
        let count = u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?) as usize;
        let width = u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) as usize;
        if count == 0 || width == 0 {
            return None;
        }
        let matrix_end = count
            .checked_mul(width)?
            .checked_mul(8)?
            .checked_add(HEADER_BYTES)?;
        let offsets_end = count
            .checked_add(1)?
            .checked_mul(4)?
            .checked_add(matrix_end)?;
        let index_end = count.checked_mul(4)?.checked_add(offsets_end)?;
        (index_end <= bytes.len()).then_some(Self {
            width,
            matrix_end,
            offsets_end,
            index_end,
        })
    }

    pub(super) fn view<'a>(&self, bytes: &'a [u8]) -> Option<View<'a>> {
        Some(View {
            width: self.width,
            matrix: bytemuck::try_cast_slice(bytes.get(HEADER_BYTES..self.matrix_end)?).ok()?,
            offsets: bytemuck::try_cast_slice(bytes.get(self.matrix_end..self.offsets_end)?)
                .ok()?,
            index: bytemuck::try_cast_slice(bytes.get(self.offsets_end..self.index_end)?).ok()?,
            names: bytes.get(self.index_end..)?,
        })
    }
}

impl View<'_> {
    fn name(&self, row: usize) -> &[u8] {
        &self.names[self.offsets[row] as usize..self.offsets[row + 1] as usize]
    }

    pub(super) fn vector(&self, word: &str) -> Option<Vec<f64>> {
        let word = word.as_bytes();
        let position = self
            .index
            .partition_point(|&row| self.name(row as usize) < word);
        let row = *self.index.get(position)? as usize;
        (self.name(row) == word).then(|| self.matrix[row * self.width..][..self.width].to_vec())
    }

    pub(super) fn scan(
        &self,
        queries: &[&[f64]],
        keep: impl Fn(usize, Millionths) -> bool + Sync,
    ) -> Result<Vec<Chunk>, &'static str> {
        if queries[0].len() != self.width {
            return Err("packed vector dimensions differ from query dimensions");
        }
        self.matrix
            .par_chunks(self.width.saturating_mul(ROWS_PER_CHUNK))
            .enumerate()
            .map(|(chunk_index, rows)| {
                let mut chunk = Chunk {
                    hits: vec![Vec::new(); queries.len()],
                    values: (rows.len() / self.width) as u64,
                    values_without_vector: 0,
                };
                let mut dots = vec![0.0; queries.len()];
                for (index, row) in rows.chunks_exact(self.width).enumerate() {
                    let mut squares = 0.0;
                    dots.fill(0.0);
                    for (column, &value) in row.iter().enumerate() {
                        let square = value * value;
                        if value != 0.0 && square == 0.0 {
                            return Err(
                                "packed vector component exceeds the supported numeric range",
                            );
                        }
                        squares += square;
                        for (dot, query) in dots.iter_mut().zip(queries) {
                            *dot += value * query[column];
                        }
                    }
                    if !squares.is_finite() {
                        return Err("packed vector norm exceeds the supported numeric range");
                    }
                    if squares == 0.0 {
                        chunk.values_without_vector += 1;
                        continue;
                    }
                    let norm = squares.sqrt();
                    for (query, &dot) in dots.iter().enumerate() {
                        let similarity = super::rounded_cosine(dot, norm);
                        if keep(query, similarity) {
                            let row = chunk_index * ROWS_PER_CHUNK + index;
                            let name = CompactString::from_utf8(self.name(row))
                                .map_err(|_| "invalid packed vector name")?;
                            chunk.hits[query].push((name, similarity));
                        }
                    }
                }
                Ok(chunk)
            })
            .collect()
    }
}

pub(super) fn write(
    table: &VectorTable,
    destination: &std::path::Path,
    mut out: impl Write + Seek,
) -> Result<(), VectorTableError> {
    let io_error = |source| VectorTableError::io(destination, source);
    let invalid = |detail: &str| VectorTableError::InvalidBundle {
        path: destination.to_owned(),
        detail: detail.into(),
    };
    out.write_all(&[0; HEADER_BYTES]).map_err(io_error)?;
    let mut width = None;
    let mut names = Vec::new();
    let mut offsets = vec![0u32];
    let mut vector = Vec::new();
    for (start, bytes) in table.chunks() {
        for (offset, line) in lines(start, bytes) {
            let (name, numbers) = split(line);
            text(name, offset).map_err(|error| table.malformed(error))?;
            vector.clear();
            parse_numbers(numbers, offset, |value| vector.push(value))
                .map_err(|error| table.malformed(error))?;
            if vector.is_empty()
                || *width.get_or_insert(vector.len()) != vector.len()
                || !vector
                    .iter()
                    .map(|value| value * value)
                    .sum::<f64>()
                    .is_finite()
            {
                return Err(table.malformed(Malformed {
                    offset,
                    detail: "packed rows require equal, nonzero dimensions and finite norms".into(),
                }));
            }
            names.extend_from_slice(name);
            offsets.push(
                u32::try_from(names.len())
                    .map_err(|_| invalid("packed vocabulary exceeds 4 GiB"))?,
            );
            out.write_all(bytemuck::cast_slice(&vector))
                .map_err(io_error)?;
        }
    }
    let width = width
        .and_then(|width| u32::try_from(width).ok())
        .ok_or_else(|| invalid("unsupported packed vector dimensions"))?;
    let count =
        u32::try_from(offsets.len() - 1).map_err(|_| invalid("too many packed vector rows"))?;
    let mut index: Vec<_> = (0..count).collect();
    let name =
        |row: u32| &names[offsets[row as usize] as usize..offsets[row as usize + 1] as usize];
    index.sort_unstable_by(|&left, &right| name(left).cmp(name(right)).then(left.cmp(&right)));
    out.write_all(bytemuck::cast_slice(&offsets))
        .map_err(io_error)?;
    out.write_all(bytemuck::cast_slice(&index))
        .map_err(io_error)?;
    out.write_all(&names).map_err(io_error)?;
    out.seek(io::SeekFrom::Start(0)).map_err(io_error)?;
    out.write_all(MAGIC).map_err(io_error)?;
    out.write_all(&count.to_le_bytes()).map_err(io_error)?;
    out.write_all(&width.to_le_bytes()).map_err(io_error)?;
    out.flush().map_err(io_error)
}
