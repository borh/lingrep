use std::collections::HashMap;

use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError};

use crate::export::names::SheetNames;
use crate::export::sink::PatternScan;
use crate::export::text::{split_utf16, truncate_excel};

const EXCEL_CELL_LIMIT: usize = 32_767;

#[derive(Clone, Copy, Default, serde::Deserialize)]
pub(crate) enum WorkbookLocale {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "ja")]
    Japanese,
}

impl WorkbookLocale {
    fn text(self, key: &str) -> &str {
        if matches!(self, Self::English) {
            return match key {
                "corpus" => "Corpus",
                "corpus_id" => "Corpus identifier",
                "dictionary" => "Dictionary",
                "revision" => "Run number",
                "exported" => "Exported at",
                "scan_scope" => "Scope",
                "skipped_sentences" => "Skipped sentences",
                "filters" => "Filters",
                "overlaps" => "Overlap policy",
                "exact_matches" => "Total matches",
                "exported_rows" => "Exported rows",
                "rows_truncated" => "Rows omitted",
                "pattern" => "Pattern",
                "pattern (cont.)" => "Pattern (continued)",
                "sheet" => "Sheet",
                "complete unfiltered corpus" => "Whole corpus, without filters",
                "unfiltered corpus except the skipped sentences" => {
                    "Whole corpus without filters, excluding skipped sentences"
                }
                "accepted search scope" => "Selected scope",
                "accepted search scope except the skipped sentences" => {
                    "Selected scope, excluding skipped sentences"
                }
                _ => key,
            };
        }
        match key {
            "corpus" => "コーパス",
            "corpus_id" => "コーパス識別子",
            "dictionary" => "辞書",
            "revision" => "検索番号",
            "exported" => "出力日時",
            "scan_scope" => "検索範囲",
            "skipped_sentences" => "省略した文",
            "filters" => "絞り込み条件",
            "overlaps" => "重複の扱い",
            "exact_matches" => "一致の総数",
            "exported_rows" => "出力した行数",
            "rows_truncated" => "行数の上限による省略",
            "pattern" => "パターン",
            "pattern (cont.)" => "パターン（続き）",
            "sheet" => "シート",
            "complete unfiltered corpus" => "コーパス全体（絞り込みなし）",
            "unfiltered corpus except the skipped sentences" => {
                "省略した文を除くコーパス全体（絞り込みなし）"
            }
            "accepted search scope" => "この検索で選んだ範囲",
            "accepted search scope except the skipped sentences" => {
                "省略した文を除く、この検索で選んだ範囲"
            }
            _ => key,
        }
    }

    pub(crate) fn omission_notice(
        self,
        omissions: Option<&lingrep_core::execution::OversizedSentenceOmissions>,
    ) -> Option<String> {
        if matches!(self, Self::English) {
            return crate::revision_status::omission_notice(omissions);
        }
        let omissions = omissions.filter(|omissions| omissions.count > 0)?;
        let size = omissions.first_actual as f64 / (1 << 20) as f64;
        let limit = omissions.limit as f64 / (1 << 20) as f64;
        Some(format!(
            "サイズの上限を超えた {} 文を省略しました（最初の文: {}、トークン化後の推定サイズ: 約 {size:.1} MiB、上限: 約 {limit:.1} MiB）。",
            omissions.count, omissions.first_ordinal
        ))
    }
}

pub(crate) struct AboutMeta {
    pub locale: WorkbookLocale,
    pub scan_scope: String,
    pub skipped_sentences: Option<String>,
    pub filters: String,
    /// `catalog`, `keep` or `longest`: the run's treatment of overlapping
    /// records of different patterns.
    pub overlaps: &'static str,
    pub corpus: String,
    pub corpus_id: String,
    pub dictionary: String,
    pub revision: u64,
    pub exact_matches: u64,
    pub exported_rows: u64,
    pub pattern_source: String,
}

/// Every string cell goes through this so the writer — not the caller — owns the
/// Excel-limit invariant.
fn write_cell<'a>(
    sheet: &mut Worksheet,
    row: u32,
    col: u16,
    text: impl Into<std::borrow::Cow<'a, str>>,
) -> Result<(), XlsxError> {
    sheet.write_string(row, col, truncate_excel(text, EXCEL_CELL_LIMIT))?;
    Ok(())
}

pub(crate) fn build_workbook(
    about: &AboutMeta,
    patterns: Vec<PatternScan>,
    sections: &HashMap<u64, String>,
    exported_at: &str,
) -> Result<Vec<u8>, XlsxError> {
    let mut workbook = Workbook::new();
    let bold = Format::new().set_bold();

    let mut r = {
        let sheet = workbook.add_worksheet();
        sheet.set_name("About")?;
        let mut r = 0u32;

        write_cell(sheet, r, 0, about.locale.text("corpus"))?;
        write_cell(sheet, r, 1, &about.corpus)?;
        r += 1;
        write_cell(sheet, r, 0, about.locale.text("corpus_id"))?;
        write_cell(sheet, r, 1, &about.corpus_id)?;
        r += 1;
        write_cell(sheet, r, 0, about.locale.text("dictionary"))?;
        write_cell(sheet, r, 1, &about.dictionary)?;
        r += 1;
        write_cell(sheet, r, 0, about.locale.text("revision"))?;
        sheet.write_number(r, 1, about.revision as f64)?;
        r += 1;
        write_cell(sheet, r, 0, about.locale.text("exported"))?;
        write_cell(sheet, r, 1, exported_at)?;
        r += 1;
        write_cell(sheet, r, 0, about.locale.text("scan_scope"))?;
        write_cell(sheet, r, 1, about.locale.text(&about.scan_scope))?;
        r += 1;
        if let Some(skipped) = &about.skipped_sentences {
            write_cell(sheet, r, 0, about.locale.text("skipped_sentences"))?;
            write_cell(sheet, r, 1, skipped)?;
            r += 1;
        }
        write_cell(sheet, r, 0, about.locale.text("filters"))?;
        write_cell(sheet, r, 1, &about.filters)?;
        r += 1;
        write_cell(sheet, r, 0, about.locale.text("overlaps"))?;
        write_cell(sheet, r, 1, about.overlaps)?;
        r += 1;
        write_cell(sheet, r, 0, about.locale.text("exact_matches"))?;
        sheet.write_number(r, 1, about.exact_matches as f64)?;
        r += 1;
        write_cell(sheet, r, 0, about.locale.text("exported_rows"))?;
        sheet.write_number(r, 1, about.exported_rows as f64)?;
        r += 1;
        write_cell(sheet, r, 0, about.locale.text("rows_truncated"))?;
        write_cell(
            sheet,
            r,
            1,
            if about.exact_matches > about.exported_rows {
                "true"
            } else {
                "false"
            },
        )?;
        r += 1;

        let mut source = about.pattern_source.as_str();
        let mut label = "pattern";
        loop {
            let (value, remaining) = split_utf16(source, EXCEL_CELL_LIMIT);
            write_cell(sheet, r, 0, about.locale.text(label))?;
            write_cell(sheet, r, 1, value)?;
            r += 1;
            if remaining.is_empty() {
                break;
            }
            label = "pattern (cont.)";
            source = remaining;
        }

        // per-pattern breakdown
        r += 1;
        for (i, h) in ["pattern", "sheet", "exact_matches", "exported_rows"]
            .into_iter()
            .enumerate()
        {
            sheet.write_string_with_format(
                r,
                i as u16,
                truncate_excel(about.locale.text(h), EXCEL_CELL_LIMIT),
                &bold,
            )?;
        }
        r + 1
    };

    let mut names = SheetNames::default();
    for p in patterns {
        let name = (!p.rows.is_empty()).then(|| names.assign(&p.name));
        let summary = workbook.worksheet_from_index(0)?;
        write_cell(summary, r, 0, p.name)?;
        write_cell(summary, r, 1, name.as_deref().unwrap_or("—"))?;
        summary.write_number(r, 2, p.exact_matches as f64)?;
        summary.write_number(r, 3, p.rows.len() as f64)?;
        r += 1;

        let Some(name) = name else { continue };
        let sheet = workbook.add_worksheet();
        sheet.set_name(name)?;
        for (c, h) in ["sentence", "left", "key", "right", "sections"]
            .into_iter()
            .enumerate()
        {
            sheet.write_string_with_format(
                0,
                c as u16,
                truncate_excel(h, EXCEL_CELL_LIMIT),
                &bold,
            )?;
        }
        sheet.set_freeze_panes(1, 0)?;
        for (i, row) in p.rows.into_iter().enumerate() {
            let rr = (i + 1) as u32;
            sheet.write_number(rr, 0, row.sentence_index as f64)?;
            write_cell(sheet, rr, 1, row.left)?;
            write_cell(sheet, rr, 2, row.key)?;
            write_cell(sheet, rr, 3, row.right)?;
            write_cell(
                sheet,
                rr,
                4,
                sections.get(&row.sentence_index).map_or("", String::as_str),
            )?;
        }
    }

    workbook.save_to_buffer()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::sink::{ExportRowRaw, PatternScan};
    use calamine::{Data, Reader, Xlsx};
    use std::collections::HashMap;
    use std::io::Cursor;

    fn about() -> AboutMeta {
        AboutMeta {
            locale: WorkbookLocale::English,
            scan_scope: "complete unfiltered corpus".into(),
            skipped_sentences: None,
            filters: "none".into(),
            overlaps: "catalog",
            corpus: "papers-corpus".into(),
            corpus_id: "a3f9c2e10b74".into(),
            dictionary: "unidic-cwj-202512".into(),
            revision: 7,
            exact_matches: 3,
            exported_rows: 2,
            pattern_source: "verb := [upos=VERB].".into(),
        }
    }
    fn open(bytes: Vec<u8>) -> Xlsx<Cursor<Vec<u8>>> {
        Xlsx::new(Cursor::new(bytes)).unwrap()
    }

    #[test]
    fn writes_about_and_pattern_sheets() {
        let patterns = vec![PatternScan {
            name: "verb".into(),
            exact_matches: 3,
            rows: vec![
                ExportRowRaw {
                    sentence_index: 142,
                    left: "だと".into(),
                    key: "思った".into(),
                    right: "のは".into(),
                },
                ExportRowRaw {
                    sentence_index: 207,
                    left: "すぐに".into(),
                    key: "走った".into(),
                    right: "。".into(),
                },
            ],
        }];
        let mut sections = HashMap::new();
        sections.insert(142u64, "methods".to_string());
        sections.insert(207u64, "results".to_string());
        let bytes = build_workbook(&about(), patterns, &sections, "2026-07-23T14:20:31Z").unwrap();
        let mut wb = open(bytes);
        assert_eq!(
            wb.sheet_names(),
            vec!["About".to_string(), "verb".to_string()]
        );
        let verb = wb.worksheet_range("verb").unwrap();
        assert_eq!(
            verb.get_value((0, 0)),
            Some(&Data::String("sentence".into()))
        );
        assert_eq!(verb.get_value((1, 0)), Some(&Data::Float(142.0)));
        assert_eq!(verb.get_value((1, 2)), Some(&Data::String("思った".into())));
        assert_eq!(
            verb.get_value((1, 4)),
            Some(&Data::String("methods".into()))
        );
        let about_sheet = wb.worksheet_range("About").unwrap();
        assert!(
            about_sheet
                .rows()
                .any(|r| r.contains(&Data::String("a3f9c2e10b74".into())))
        );
        assert!(about_sheet.rows().any(|r| r.contains(&Data::Float(3.0))));
        assert!(
            about_sheet
                .rows()
                .any(|r| r.contains(&Data::String("Whole corpus, without filters".into())))
        );
    }

    #[test]
    fn every_cell_stays_within_excel_limit_and_source_is_preserved_in_continuations() {
        let big = "字A🦊e\u{301}".repeat(16_000);
        let mut meta = about();
        meta.pattern_source = big.clone();
        let patterns = vec![PatternScan {
            name: "字".repeat(50),
            exact_matches: 1,
            rows: vec![ExportRowRaw {
                sentence_index: 1,
                left: big.clone(),
                key: "猫".into(),
                right: String::new(),
            }],
        }];
        let bytes = build_workbook(
            &meta,
            patterns,
            &std::collections::HashMap::new(),
            "2026-07-23T14:20:31Z",
        )
        .unwrap();
        let mut wb = open(bytes);
        for name in wb.sheet_names().clone() {
            for row in wb.worksheet_range(&name).unwrap().rows() {
                for cell in row {
                    if let Data::String(s) = cell {
                        assert!(
                            s.encode_utf16().count() <= 32_767,
                            "cell over Excel limit: {}",
                            s.encode_utf16().count()
                        );
                    }
                }
            }
        }
        let about_sheet = wb.worksheet_range("About").unwrap();
        let recovered: String = about_sheet
            .rows()
            .take_while(|row| !matches!(row.get(1), Some(Data::String(s)) if s == "Sheet"))
            .filter(|row| matches!(row.first(), Some(Data::String(k)) if k == "Pattern" || k == "Pattern (continued)"))
            .filter_map(|row| match row.get(1) {
                Some(Data::String(value)) => Some(value.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(recovered, big);
    }

    #[test]
    fn the_breakdown_names_only_sheets_with_rows_in_pattern_order() {
        let cases = [
            ("noun", None),
            ("About", Some("About~2")),
            ("About~2", None),
            ("about", Some("about~3")),
            ("*/", Some("pattern-2")),
        ];
        let patterns = cases
            .into_iter()
            .map(|(name, sheet)| PatternScan {
                name: name.into(),
                exact_matches: 42,
                rows: sheet
                    .into_iter()
                    .map(|_| ExportRowRaw {
                        sentence_index: 3,
                        left: String::new(),
                        key: name.into(),
                        right: String::new(),
                    })
                    .collect(),
            })
            .collect();
        let bytes =
            build_workbook(&about(), patterns, &HashMap::new(), "2026-07-23T14:20:31Z").unwrap();
        let mut wb = open(bytes);
        assert_eq!(
            wb.sheet_names(),
            ["About", "About~2", "about~3", "pattern-2"]
        );
        let summary = wb.worksheet_range("About").unwrap();
        let mut rows = summary.rows().rev();
        for (name, sheet) in cases.into_iter().rev() {
            let row = rows.next().unwrap();
            assert_eq!(row[0], Data::String(name.into()));
            assert_eq!(row[1], Data::String(sheet.unwrap_or("—").into()));
            assert_eq!(row[2], Data::Float(42.0));
            assert_eq!(row[3], Data::Float(if sheet.is_some() { 1.0 } else { 0.0 }));
            if let Some(sheet) = sheet {
                let hits = wb.worksheet_range(sheet).unwrap();
                assert_eq!(hits.get_value((1, 2)), Some(&Data::String(name.into())));
            }
        }
    }

    #[test]
    fn zero_patterns_yields_about_only() {
        let bytes = build_workbook(
            &AboutMeta {
                exact_matches: 0,
                exported_rows: 0,
                ..about()
            },
            vec![],
            &std::collections::HashMap::new(),
            "2026-07-23T14:20:31Z",
        )
        .unwrap();
        assert_eq!(open(bytes).sheet_names(), vec!["About".to_string()]);
    }

    #[test]
    fn trust_boundary_no_path_in_any_cell() {
        let patterns = vec![PatternScan {
            name: "verb".into(),
            exact_matches: 1,
            rows: vec![ExportRowRaw {
                sentence_index: 1,
                left: String::new(),
                key: "猫".into(),
                right: String::new(),
            }],
        }];
        let bytes = build_workbook(
            &about(),
            patterns,
            &std::collections::HashMap::new(),
            "2026-07-23T14:20:31Z",
        )
        .unwrap();
        let mut wb = open(bytes);
        for name in wb.sheet_names().clone() {
            for row in wb.worksheet_range(&name).unwrap().rows() {
                for cell in row {
                    if let Data::String(s) = cell {
                        assert!(!s.contains('/') && !s.contains("/tmp"), "path in cell: {s}");
                    }
                }
            }
        }
    }

    // Measurement harness (ignored, not a correctness assertion): build a
    // full-cap export so `/usr/bin/time -v` can capture the process peak RSS.
    // Run: /usr/bin/time -v cargo test -p lingrep-web --lib --release \
    //        measure_peak_rss_full_export -- --ignored --nocapture --exact
    #[test]
    #[ignore = "measurement only; see docs/PERFORMANCE_REQUIREMENTS.md"]
    fn measure_peak_rss_full_export() {
        const ROWS: usize = 100_000; // MAX_EXPORT_ROWS
        // Worst case: every KWIC field at EXPORT_KWIC_CHAR_CAP (256 chars) of
        // multibyte text — the memory ceiling the cap guarantees, far beyond
        // any real whole-sentence context.
        let left = "あ".repeat(256);
        let key = "い".repeat(256);
        let right = "う".repeat(256);
        let rows: Vec<ExportRowRaw> = (0..ROWS)
            .map(|i| ExportRowRaw {
                sentence_index: i as u64,
                left: left.clone(),
                key: key.clone(),
                right: right.clone(),
            })
            .collect();
        let mut sections = HashMap::new();
        for i in 0..ROWS as u64 {
            sections.insert(i, "methods".to_string());
        }
        let patterns = vec![PatternScan {
            name: "verb".into(),
            exact_matches: ROWS as u64,
            rows,
        }];
        let bytes = build_workbook(&about(), patterns, &sections, "2026-07-23T14:20:31Z").unwrap();
        eprintln!("workbook bytes: {}", bytes.len());
        assert!(!bytes.is_empty());
    }
}
