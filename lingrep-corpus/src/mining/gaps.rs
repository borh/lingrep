use std::collections::BTreeMap;

use super::{MiningWork, Symbol, io};

type Endings = Vec<(usize, usize)>;
type Extensions = BTreeMap<Symbol, Endings>;

pub(super) fn visit(
    symbols: &[Option<Symbol>],
    width: usize,
    max_gap: u16,
    work: &mut MiningWork<'_>,
    emit: impl FnMut(&[Symbol], usize) -> io::Result<()>,
) -> io::Result<()> {
    let mut first = Extensions::new();
    for (index, token) in symbols.iter().enumerate() {
        work.step()?;
        if let Some(symbol) = token {
            first.entry(symbol.clone()).or_default().push((index, 1));
        }
    }
    let mut projection = Projection {
        symbols,
        path: Vec::with_capacity(width),
        width,
        max_step: usize::from(max_gap) + 1,
        work,
        emit,
    };
    projection.grow(first)
}

struct Projection<'a, 'b, F> {
    symbols: &'a [Option<Symbol>],
    path: Vec<Symbol>,
    width: usize,
    max_step: usize,
    work: &'a mut MiningWork<'b>,
    emit: F,
}

impl<F: FnMut(&[Symbol], usize) -> io::Result<()>> Projection<'_, '_, F> {
    fn grow(&mut self, extensions: Extensions) -> io::Result<()> {
        for (symbol, mut endings) in extensions {
            self.path.push(symbol);
            let occurrences = endings.iter().try_fold(0usize, |count, &(_, amount)| {
                count.checked_add(amount).ok_or_else(count_overflow)
            })?;
            (self.emit)(&self.path, occurrences)?;
            if self.path.len() < self.width {
                endings.sort_unstable_by_key(|(index, _)| *index);
                let mut endings = endings.into_iter().peekable();
                let mut next = Extensions::new();
                while let Some((end, mut count)) = endings.next() {
                    while endings.peek().is_some_and(|&(index, _)| index == end) {
                        count = count
                            .checked_add(endings.next().expect("peeked ending").1)
                            .ok_or_else(count_overflow)?;
                    }
                    let until = self
                        .symbols
                        .len()
                        .min(end.saturating_add(self.max_step + 1));
                    for index in end + 1..until {
                        self.work.step()?;
                        if let Some(symbol) = &self.symbols[index] {
                            next.entry(symbol.clone()).or_default().push((index, count));
                        }
                    }
                }
                self.grow(next)?;
            }
            self.path.pop();
        }
        Ok(())
    }
}

fn count_overflow() -> io::Error {
    io::Error::other("occurrence count for a gapped sequence exceeds the supported range")
}
