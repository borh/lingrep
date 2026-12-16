use std::collections::HashMap;

use lingrep_core::execution::{ExecutionError, MatchSink, SentenceLocation, SinkControl};
use lingrep_core::fsm::Match;

use crate::derived_patterns::contiguous_chains;
use crate::export::text::truncate_cell;
use crate::inspection::write_kwic;
use crate::snapshot::{Compounds, PatternDescriptor, PatternKey};
use lingrep_core::token_match::TokenSequence;

pub(crate) struct ExportRowRaw {
    pub sentence_index: u64,
    pub left: String,
    pub key: String,
    pub right: String,
}

pub(crate) struct PatternScan {
    pub name: String,
    pub exact_matches: u64,
    pub rows: Vec<ExportRowRaw>,
}

pub(crate) struct ExportScanData {
    pub patterns: Vec<PatternScan>,
    pub exact_matches: u64,
    pub exported_rows: usize,
}

pub(crate) struct ExportSink<'a> {
    patterns: Vec<PatternScan>,
    authored: HashMap<&'a str, PatternKey>,
    max_rows: usize,
    max_rows_per_pattern: usize,
    kwic_char_cap: usize,
    kwic: [String; 3],
    compounds: Compounds,
    compound_ids: HashMap<&'a [PatternKey], PatternKey>,
    exact_matches: u64,
    exported_rows: usize,
}

impl<'a> ExportSink<'a> {
    pub(crate) fn new(
        catalog: &'a [PatternDescriptor],
        max_rows: usize,
        max_rows_per_pattern: usize,
        kwic_char_cap: usize,
        compounds: Compounds,
    ) -> Self {
        let mut patterns = Vec::with_capacity(catalog.len());
        let mut authored = HashMap::new();
        let mut compound_ids = HashMap::new();
        for descriptor in catalog {
            if let Some(components) = descriptor.components() {
                compound_ids.insert(components, descriptor.key);
            } else {
                authored.insert(descriptor.name.as_str(), descriptor.key);
            }
            patterns.push(PatternScan {
                name: descriptor.name.clone(),
                exact_matches: 0,
                rows: Vec::new(),
            });
        }
        Self {
            patterns,
            authored,
            max_rows,
            max_rows_per_pattern,
            kwic_char_cap,
            compounds,
            kwic: Default::default(),
            compound_ids,
            exact_matches: 0,
            exported_rows: 0,
        }
    }

    pub(crate) fn finish(self) -> ExportScanData {
        ExportScanData {
            patterns: self.patterns,
            exact_matches: self.exact_matches,
            exported_rows: self.exported_rows,
        }
    }

    fn pattern_key(&self, matched: &Match) -> Result<PatternKey, ExecutionError> {
        self.authored
            .get(matched.pattern.as_str())
            .copied()
            .ok_or_else(|| ExecutionError::Sink("match referenced an unknown pattern".into()))
    }

    fn record(
        &mut self,
        sentence_index: u64,
        sentence: &dyn TokenSequence,
        key: PatternKey,
        span: std::ops::Range<usize>,
    ) {
        let pattern = &mut self.patterns[key.index()];
        self.exact_matches += 1;
        pattern.exact_matches += 1;
        if self.exported_rows >= self.max_rows || pattern.rows.len() >= self.max_rows_per_pattern {
            return;
        }
        // Keep enough UTF-8 bytes for one extra character so truncate_cell
        // can distinguish an exact fit from a truncated value.
        let max_bytes = self.kwic_char_cap.saturating_add(1).saturating_mul(4);
        write_kwic(&mut self.kwic, sentence, span, max_bytes);
        let [left, key, right] = &self.kwic;
        pattern.rows.push(ExportRowRaw {
            sentence_index,
            left: truncate_cell(left, self.kwic_char_cap),
            key: truncate_cell(key, self.kwic_char_cap),
            right: truncate_cell(right, self.kwic_char_cap),
        });
        self.exported_rows += 1;
    }
}

impl MatchSink for ExportSink<'_> {
    type Error = ExecutionError;

    fn push(
        &mut self,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        let ordinal = location.corpus_sentence_ordinal;
        if self.compounds.derived() {
            let mut spans = Vec::with_capacity(matches.len());
            for matched in matches {
                spans.push((self.pattern_key(matched)?, matched.start, matched.end));
            }
            let chains = contiguous_chains(&spans)
                .map_err(|error| ExecutionError::SinkLimit(error.to_string()))?
                .chains;
            for chain in chains {
                let key = self
                    .compound_ids
                    .get(chain.components.as_slice())
                    .ok_or_else(|| {
                        ExecutionError::Sink("compound absent from the displayed catalog".into())
                    })?;
                spans.push((*key, chain.start, chain.end));
            }
            spans.sort_unstable_by_key(|&(key, start, end)| {
                (start, end, self.patterns[key.index()].name.as_str())
            });
            for (key, start, end) in spans {
                self.record(ordinal, sentence, key, start..end);
            }
        } else {
            for matched in matches {
                let key = self.pattern_key(matched)?;
                self.record(ordinal, sentence, key, matched.start..matched.end);
            }
        }
        // `max_rows` caps exported rows, not publication: a match past the cap
        // still counts toward the exact totals this scan reports.
        //
        // The runner validates this count against the supplied slice; a derived
        // compound is output built from these records, not one of them.
        Ok(SinkControl::Continue {
            records_emitted: matches.len(),
        })
    }
}

#[cfg(test)]
pub(crate) fn test_catalog(names: &[&str]) -> Vec<PatternDescriptor> {
    names
        .iter()
        .enumerate()
        .map(|(i, name)| PatternDescriptor {
            key: PatternKey::new(i).unwrap(),
            name: (*name).to_owned(),
            exact_total: 0,
            metadata: Box::default(),
            metadata_conflicts: Box::default(),
            origin: crate::snapshot::PatternOrigin::Authored { chained_total: 0 },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use compact_str::CompactString;
    use lingrep_core::token_match::TokenInfo;

    const DERIVE: Compounds = Compounds::Derive(crate::snapshot::CompoundCategory::Compound);

    fn compound(descriptor: &mut PatternDescriptor, components: &[usize]) {
        descriptor.origin = crate::snapshot::PatternOrigin::Compound {
            components: components
                .iter()
                .map(|&i| PatternKey::new(i).unwrap())
                .collect(),
            coincident: Box::default(),
            adjacency: None,
        };
    }

    fn location(ordinal: u64) -> SentenceLocation {
        SentenceLocation {
            lookaround_divisions: None,
            source_metadata: None,
            corpus_sentence_ordinal: ordinal,
            document_id: lingrep_core::corpus::DocumentId::new(0),
            document_ordinal: 0,
            document_sentence_ordinal: ordinal,
            source_name: "".into(),
        }
    }

    fn tok(orth: &str) -> TokenInfo {
        TokenInfo::default().with_orth(orth)
    }
    fn m(pattern: &str, start: usize, end: usize) -> lingrep_core::fsm::Match {
        lingrep_core::fsm::Match {
            witnesses: Box::default(),
            pattern: CompactString::from(pattern),
            start,
            end,
            captures: Box::default(),
            graph_bindings: Box::default(),
            interpretations: Box::default(),
            lexical: None,
        }
    }

    proptest::proptest! {
        #[test]
        fn capped_rows_match_truncation_after_rendering(
            words in proptest::collection::vec(
                proptest::sample::select(vec!["", "あ", "hello", "🦊", "å", "🦊🦊🦊🦊"]), 1..80),
            cap in 0usize..64,
            a in 0usize..80,
            b in 0usize..80,
        ) {
            let sentence = words.into_iter().map(tok).collect::<Vec<_>>();
            let start = a.min(b).min(sentence.len());
            let end = a.max(b).min(sentence.len());
            let catalog = test_catalog(&["p"]);
            let mut sink = ExportSink::new(&catalog, 3, 3, cap, Compounds::Off);
            for span in [0..sentence.len(), start..end, end..end] {
                sink.push(&location(0), &sentence, &[m("p", span.start, span.end)]).unwrap();
                let row = sink.patterns[0].rows.last().unwrap();
                let (left, key, right) = crate::inspection::kwic_orth_split(&sentence, span);
                assert_eq!(row.left, truncate_cell(left, cap));
                assert_eq!(row.key, truncate_cell(key, cap));
                assert_eq!(row.right, truncate_cell(right, cap));
            }
        }
    }

    #[test]
    fn projects_kwic_and_groups_by_pattern() {
        let catalog = test_catalog(&["p"]);
        let mut sink = ExportSink::new(&catalog, 100, 100, 1_024, Compounds::Off);
        let s = vec![tok("だと"), tok("思っ"), tok("た"), tok("のは")];
        sink.push(&location(7), &s, &[m("p", 1, 3)]).unwrap();
        let data = sink.finish();
        assert_eq!((data.exact_matches, data.exported_rows), (1, 1));
        let p = &data.patterns[0];
        assert_eq!(p.name, "p");
        assert_eq!(p.rows[0].sentence_index, 7);
        assert_eq!(
            (
                p.rows[0].left.as_str(),
                p.rows[0].key.as_str(),
                p.rows[0].right.as_str()
            ),
            ("だと", "思った", "のは")
        );
    }
    #[test]
    fn caps_rows_but_counts_every_match() {
        let catalog = test_catalog(&["p"]);
        let mut sink = ExportSink::new(&catalog, 100, 2, 1_024, Compounds::Off);
        let s = vec![tok("あ"), tok("い")];
        for i in 0..5 {
            sink.push(&location(i), &s, &[m("p", 0, 1)]).unwrap();
        }
        let data = sink.finish();
        assert_eq!((data.exact_matches, data.exported_rows), (5, 2));
        assert_eq!(data.patterns[0].exact_matches, 5);
        assert_eq!(data.patterns[0].rows.len(), 2);
    }

    #[test]
    fn per_pattern_example_cap_does_not_crowd_out_other_patterns() {
        let catalog = test_catalog(&["p", "q"]);
        let mut sink = ExportSink::new(&catalog, 100, 2, 1_024, Compounds::Off);
        let sentence = vec![tok("あ")];
        for i in 0..30 {
            sink.push(&location(i), &sentence, &[m("p", 0, 1), m("q", 0, 1)])
                .unwrap();
        }
        let data = sink.finish();
        assert_eq!(data.exact_matches, 60);
        assert_eq!(data.exported_rows, 4);
        assert_eq!(data.patterns[0].rows.len(), 2);
        assert_eq!(data.patterns[1].rows.len(), 2);
        assert_eq!(data.patterns[0].exact_matches, 30);
        assert_eq!(data.patterns[1].exact_matches, 30);
    }
    #[test]
    fn caps_kwic_field_length() {
        let catalog = test_catalog(&["p"]);
        let mut sink = ExportSink::new(&catalog, 100, 100, 4, Compounds::Off);
        let s = vec![tok("あいうえおか"), tok("x")];
        sink.push(&location(0), &s, &[m("p", 1, 2)]).unwrap();
        assert!(sink.finish().patterns[0].rows[0].left.chars().count() <= 4);
    }

    #[test]
    fn export_includes_every_derived_contiguous_chain_when_selected() {
        let mut catalog = test_catalog(&["a", "b", "c", "bc", "ab", "abc"]);
        compound(&mut catalog[3], &[1, 2]);
        compound(&mut catalog[4], &[0, 1]);
        compound(&mut catalog[5], &[0, 1, 2]);
        let mut sink = ExportSink::new(&catalog, 100, 20, 1_024, DERIVE);
        let sentence = vec![tok("甲"), tok("乙"), tok("丙")];
        sink.push(
            &location(0),
            &sentence,
            &[m("a", 0, 1), m("b", 1, 2), m("c", 2, 3)],
        )
        .unwrap();
        let data = sink.finish();
        assert_eq!(data.exact_matches, 6);
        assert_eq!(data.patterns.len(), 6);
        for (pattern, expected) in data.patterns[3..].iter().zip(["乙丙", "甲乙", "甲乙丙"])
        {
            assert_eq!(pattern.exact_matches, 1);
            assert_eq!(pattern.rows.len(), 1);
            assert_eq!(pattern.rows[0].key, expected);
        }
    }

    #[test]
    fn an_unknown_compound_cannot_extend_the_displayed_catalog() {
        let catalog = test_catalog(&["a", "b"]);
        let mut sink = ExportSink::new(&catalog, 100, 20, 256, DERIVE);
        let error = sink
            .push(
                &location(0),
                &[tok("甲"), tok("乙")],
                &[m("a", 0, 1), m("b", 1, 2)],
            )
            .unwrap_err();
        assert!(matches!(error, ExecutionError::Sink(_)));
        assert_eq!(sink.exact_matches, 0);
    }

    #[test]
    fn compound_export_applies_the_row_cap_in_span_then_name_order() {
        let name = "複合項目〔a ＋ b〕";
        let mut catalog = test_catalog(&["b", name, "a", "龍", &format!("{name}〔2〕")]);
        compound(&mut catalog[4], &[2, 0]);
        let mut sink = ExportSink::new(&catalog, 3, 3, 256, DERIVE);
        let sentence = vec![tok("甲"), tok("乙")];
        let matches = [m("a", 0, 1), m(name, 0, 2), m("龍", 0, 2), m("b", 1, 2)];
        for ordinal in 0..2 {
            sink.push(&location(ordinal), &sentence, &matches).unwrap();
        }
        let data = sink.finish();
        assert_eq!((data.exact_matches, data.exported_rows), (10, 3));
        assert_eq!(data.patterns.len(), 5);
        assert!(data.patterns.iter().all(|p| p.exact_matches == 2));
        assert_eq!(data.patterns[4].name, format!("{name}〔2〕"));
        assert_eq!(data.patterns[2].rows[0].key, "甲");
        assert_eq!(data.patterns[1].rows[0].key, "甲乙");
        assert_eq!(data.patterns[4].rows[0].key, "甲乙");
    }

    #[test]
    fn derived_compounds_report_the_supplied_slice_count() {
        let mut catalog = test_catalog(&["a", "b", "ab"]);
        compound(&mut catalog[2], &[0, 1]);
        let mut sink = ExportSink::new(&catalog, 100, 20, 1_024, DERIVE);
        let sentence = vec![tok("甲"), tok("乙")];
        let control = sink
            .push(&location(0), &sentence, &[m("a", 0, 1), m("b", 1, 2)])
            .unwrap();
        assert_eq!(control, SinkControl::Continue { records_emitted: 2 });
        assert_eq!(sink.finish().exact_matches, 3, "one derived chain");
    }

    #[test]
    fn unknown_pattern_name_is_a_sink_error() {
        let catalog = test_catalog(&["p"]);
        let mut sink = ExportSink::new(&catalog, 100, 100, 1_024, Compounds::Off);
        let err = sink
            .push(&location(0), &[tok("あ")], &[m("other", 0, 1)])
            .unwrap_err();
        assert!(matches!(
            err,
            lingrep_core::execution::ExecutionError::Sink(_)
        ));
    }
    #[test]
    fn empty_span_keeps_the_sentence_in_the_left_context() {
        let catalog = test_catalog(&["p"]);
        let mut sink = ExportSink::new(&catalog, 3, 3, 256, Compounds::Off);
        let words = vec![tok("walk"), tok("home")];
        for i in 0..=words.len() {
            sink.push(&location(0), &words, &[m("p", i, i)]).unwrap();
        }
        let data = sink.finish();
        assert_eq!(data.exported_rows, 3);
        for row in &data.patterns[0].rows {
            assert_eq!(
                (row.left.as_str(), row.key.as_str(), row.right.as_str()),
                ("walk home", "", "")
            );
        }
    }
}
