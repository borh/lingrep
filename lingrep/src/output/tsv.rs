use std::borrow::Cow;
use std::io::{self, Write};

use crate::protocol::discovery::ColumnSpec;

use crate::protocol::OutputError;

pub const MATCHES_CONTRACT: &str = crate::protocol::ContractId::MatchesTsv.as_str();
pub const SUMMARY_CONTRACT: &str = crate::protocol::ContractId::SummarizeTsv.as_str();
pub const TOKENIZE_CONTRACT: &str = crate::protocol::ContractId::TokenizeTsv.as_str();
pub const SOURCES_CONTRACT: &str = crate::protocol::ContractId::SourcesTsv.as_str();

pub(crate) fn attributes_contract() -> crate::protocol::discovery::ContractSpec {
    crate::protocol::discovery::tsv_contract(
        crate::protocol::ContractId::AttributesTsv,
        &["coverage"],
        "Headerless per-attribute presence rows.",
        &ATTRIBUTES_SPECS,
        "TokenAttributeIndex::ALL order.",
        "Every attribute, always. Exclusions require --json.",
        &["coverage/direct-root"],
    )
}

pub(crate) fn matches_contract() -> crate::protocol::discovery::ContractSpec {
    crate::protocol::discovery::tsv_contract(
        crate::protocol::ContractId::MatchesTsv,
        &["matches"],
        "Headerless per-match evidence rows.",
        &MATCH_SPECS,
        "Canonical match order.",
        "Complete evidence or the requested first-N prefix.",
        &["matches/catalog-file-direct-root"],
    )
}

pub(crate) fn evidence_contract() -> crate::protocol::discovery::ContractSpec {
    crate::protocol::discovery::tsv_contract(
        crate::protocol::ContractId::EvidenceTsv,
        &["matches"],
        "Headerless per-word match evidence rows, selected by --tsv --evidence.",
        &EVIDENCE_SPECS,
        "Canonical match order; within a match, sentence word order.",
        "Complete evidence or the requested first-N prefix of matches.",
        &["matches/catalog-file-direct-root"],
    )
}

pub(crate) fn summarize_contract() -> crate::protocol::discovery::ContractSpec {
    crate::protocol::discovery::tsv_contract(
        crate::protocol::ContractId::SummarizeTsv,
        &["summarize"],
        "Headerless ranked typed-group frequency rows.",
        &SUMMARY_SPECS,
        concat!(
            "Sort by authored definition, token width if selected (ascending), count (descending), ",
            "and group kind (surface, rendered unit, lexical term, projected key). ",
            "For projected keys, compare field names in authored order, then field values."
        ),
        concat!(
            "Exact aggregate, optionally top N per pattern. With `--by-token-width`, ",
            "the group cell contains the typed group and its `token_width`. Top N applies to each width."
        ),
        &["summarize/catalog-file-direct-root"],
    )
}

pub(crate) fn tokenize_contract() -> crate::protocol::discovery::ContractSpec {
    crate::protocol::discovery::tsv_contract(
        crate::protocol::ContractId::TokenizeTsv,
        &["tokenize"],
        "Headerless token rows with corpus provenance.",
        &TOKENIZE_SPECS,
        "Canonical corpus sentence and token order.",
        "Complete token evidence unless the command fails.",
        &["tokenize/direct-root"],
    )
}

pub(crate) fn sources_contract() -> crate::protocol::discovery::ContractSpec {
    crate::protocol::discovery::tsv_contract(
        crate::protocol::ContractId::SourcesTsv,
        &["corpus inventory"],
        "Headerless source inventory rows.",
        &SOURCE_SPECS,
        "Stable source ordinal order.",
        "Live-discovered or recorded inventory as selected by the command.",
        &["corpus inventory/direct-root"],
    )
}

/// Lossy fixed-arity TSV row for a query match. Captures and token maps remain
/// available only through the authoritative JSONL event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchTsvRow {
    pub sequence: u64,
    pub pattern: String,
    pub source_name: String,
    pub document_ordinal: u64,
    pub document_sentence_ordinal: u64,
    pub corpus_sentence_ordinal: u64,
    pub match_start: u64,
    pub match_end: u64,
    pub left_surface: Option<String>,
    pub surface: String,
    pub right_surface: Option<String>,
}

/// One word of one match's `--evidence`, with the match's provenance repeated
/// so that every row stands alone. An absent value is an empty field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvidenceTsvRow<'a> {
    pub sequence: u64,
    pub pattern: &'a str,
    pub source_name: &'a str,
    pub document_ordinal: u64,
    pub document_sentence_ordinal: u64,
    pub corpus_sentence_ordinal: u64,
    pub match_start: u64,
    pub match_end: u64,
    pub word: &'a crate::protocol::query::EvidenceWord,
    pub sentence: &'a str,
}

/// Fixed four-column TSV projection for an exact summary row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryTsvRow {
    pub pattern: String,
    pub rank: u64,
    pub group: String,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenizeTsvRow {
    pub corpus_sentence_ordinal: u64,
    pub source_name: String,
    pub document_ordinal: u64,
    pub document_sentence_ordinal: u64,
    pub token_index: u64,
    pub orth: String,
    pub lemma: String,
    pub pos: String,
    pub cform: String,
}

/// One attribute's presence over the admitted tokens. `admitted_tokens`
/// repeats on every row so a row stands alone as the denominator its three
/// counts partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributesTsvRow {
    pub attribute: String,
    pub present: u64,
    pub unspecified: u64,
    pub absent: u64,
    pub admitted_tokens: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceTsvRow {
    pub ordinal: u64,
    pub logical_name: String,
    pub target_group_ordinal: u64,
    pub external_target: bool,
    pub target_multiplicity: Option<u64>,
}

/// Write one tab-delimited field using RFC-4180-style quoting. Only TAB, LF,
/// CR, and quote require quoting; the field is otherwise emitted unchanged.
pub fn write_tsv_field<W: Write>(writer: &mut W, value: &str) -> io::Result<()> {
    if value.contains(['\t', '\n', '\r', '"']) {
        writer.write_all(b"\"")?;
        for chunk in value.split_inclusive('"') {
            writer.write_all(chunk.as_bytes())?;
            if chunk.ends_with('"') {
                writer.write_all(b"\"")?;
            }
        }
        writer.write_all(b"\"")
    } else {
        writer.write_all(value.as_bytes())
    }
}

/// One TSV column: its contract name and the field text of a row.
struct Column<R> {
    name: &'static str,
    value: for<'r> fn(&'r R) -> Cow<'r, str>,
}

/// The contract columns of `columns`, in order.
const fn specs<R, const N: usize>(columns: &[Column<R>; N]) -> [ColumnSpec; N] {
    let mut specs = [ColumnSpec {
        name: "",
        description: "",
    }; N];
    let mut index = 0;
    while index < N {
        specs[index] = ColumnSpec {
            name: columns[index].name,
            description: columns[index].name,
        };
        index += 1;
    }
    specs
}

fn number(value: u64) -> Cow<'static, str> {
    Cow::Owned(value.to_string())
}

fn optional(value: Option<&str>) -> Cow<'_, str> {
    Cow::Borrowed(value.unwrap_or(""))
}

const MATCH_COLUMNS: [Column<MatchTsvRow>; 11] = [
    Column {
        name: "sequence",
        value: |row| number(row.sequence),
    },
    Column {
        name: "pattern",
        value: |row| Cow::Borrowed(&row.pattern),
    },
    Column {
        name: "source_name",
        value: |row| Cow::Borrowed(&row.source_name),
    },
    Column {
        name: "document_ordinal",
        value: |row| number(row.document_ordinal),
    },
    Column {
        name: "document_sentence_ordinal",
        value: |row| number(row.document_sentence_ordinal),
    },
    Column {
        name: "corpus_sentence_ordinal",
        value: |row| number(row.corpus_sentence_ordinal),
    },
    Column {
        name: "match_start",
        value: |row| number(row.match_start),
    },
    Column {
        name: "match_end",
        value: |row| number(row.match_end),
    },
    Column {
        name: "left_surface",
        value: |row| optional(row.left_surface.as_deref()),
    },
    Column {
        name: "surface",
        value: |row| Cow::Borrowed(&row.surface),
    },
    Column {
        name: "right_surface",
        value: |row| optional(row.right_surface.as_deref()),
    },
];
const MATCH_SPECS: [ColumnSpec; 11] = specs(&MATCH_COLUMNS);

const fn evidence_columns<'a>() -> [Column<EvidenceTsvRow<'a>>; 19] {
    [
        Column {
            name: "sequence",
            value: |row| number(row.sequence),
        },
        Column {
            name: "pattern",
            value: |row| Cow::Borrowed(row.pattern),
        },
        Column {
            name: "source_name",
            value: |row| Cow::Borrowed(row.source_name),
        },
        Column {
            name: "document_ordinal",
            value: |row| number(row.document_ordinal),
        },
        Column {
            name: "document_sentence_ordinal",
            value: |row| number(row.document_sentence_ordinal),
        },
        Column {
            name: "corpus_sentence_ordinal",
            value: |row| number(row.corpus_sentence_ordinal),
        },
        Column {
            name: "match_start",
            value: |row| number(row.match_start),
        },
        Column {
            name: "match_end",
            value: |row| number(row.match_end),
        },
        Column {
            name: "word",
            value: |row| number(row.word.word),
        },
        Column {
            name: "roles",
            value: |row| Cow::Owned(row.word.roles.join(",")),
        },
        Column {
            name: "in_span",
            value: |row| Cow::Owned(row.word.in_span.to_string()),
        },
        Column {
            name: "text",
            value: |row| optional(row.word.text.as_deref()),
        },
        Column {
            name: "lemma",
            value: |row| optional(row.word.lemma.as_deref()),
        },
        Column {
            name: "norm",
            value: |row| optional(row.word.norm.as_deref()),
        },
        Column {
            name: "upos",
            value: |row| optional(row.word.upos.as_deref()),
        },
        Column {
            name: "xpos",
            value: |row| optional(row.word.xpos.as_deref()),
        },
        Column {
            name: "head",
            value: |row| optional(row.word.head.as_deref()),
        },
        Column {
            name: "rel",
            value: |row| optional(row.word.rel.as_deref()),
        },
        Column {
            name: "sentence",
            value: |row| Cow::Borrowed(row.sentence),
        },
    ]
}
const EVIDENCE_SPECS: [ColumnSpec; 19] = specs(&evidence_columns());

const SUMMARY_COLUMNS: [Column<SummaryTsvRow>; 4] = [
    Column {
        name: "pattern",
        value: |row| Cow::Borrowed(&row.pattern),
    },
    Column {
        name: "rank",
        value: |row| number(row.rank),
    },
    Column {
        name: "group",
        value: |row| Cow::Borrowed(&row.group),
    },
    Column {
        name: "count",
        value: |row| number(row.count),
    },
];
const SUMMARY_SPECS: [ColumnSpec; 4] = specs(&SUMMARY_COLUMNS);

const TOKENIZE_COLUMNS: [Column<TokenizeTsvRow>; 9] = [
    Column {
        name: "corpus_sentence_ordinal",
        value: |row| number(row.corpus_sentence_ordinal),
    },
    Column {
        name: "source_name",
        value: |row| Cow::Borrowed(&row.source_name),
    },
    Column {
        name: "document_ordinal",
        value: |row| number(row.document_ordinal),
    },
    Column {
        name: "document_sentence_ordinal",
        value: |row| number(row.document_sentence_ordinal),
    },
    Column {
        name: "token_index",
        value: |row| number(row.token_index),
    },
    Column {
        name: "orth",
        value: |row| Cow::Borrowed(&row.orth),
    },
    Column {
        name: "lemma",
        value: |row| Cow::Borrowed(&row.lemma),
    },
    Column {
        name: "pos",
        value: |row| Cow::Borrowed(&row.pos),
    },
    Column {
        name: "cform",
        value: |row| Cow::Borrowed(&row.cform),
    },
];
const TOKENIZE_SPECS: [ColumnSpec; 9] = specs(&TOKENIZE_COLUMNS);

const ATTRIBUTES_COLUMNS: [Column<AttributesTsvRow>; 5] = [
    Column {
        name: "attribute",
        value: |row| Cow::Borrowed(&row.attribute),
    },
    Column {
        name: "present",
        value: |row| number(row.present),
    },
    Column {
        name: "unspecified",
        value: |row| number(row.unspecified),
    },
    Column {
        name: "absent",
        value: |row| number(row.absent),
    },
    Column {
        name: "admitted_tokens",
        value: |row| number(row.admitted_tokens),
    },
];
const ATTRIBUTES_SPECS: [ColumnSpec; 5] = specs(&ATTRIBUTES_COLUMNS);

const SOURCE_COLUMNS: [Column<SourceTsvRow>; 5] = [
    Column {
        name: "ordinal",
        value: |row| number(row.ordinal),
    },
    Column {
        name: "logical_name",
        value: |row| Cow::Borrowed(&row.logical_name),
    },
    Column {
        name: "target_group_ordinal",
        value: |row| number(row.target_group_ordinal),
    },
    Column {
        name: "external_target",
        value: |row| Cow::Owned(row.external_target.to_string()),
    },
    Column {
        name: "target_multiplicity",
        value: |row| row.target_multiplicity.map_or(Cow::Borrowed(""), number),
    },
];
const SOURCE_SPECS: [ColumnSpec; 5] = specs(&SOURCE_COLUMNS);

pub fn write_match_tsv<W: Write>(writer: &mut W, row: &MatchTsvRow) -> Result<(), OutputError> {
    write_tsv_row(writer, &MATCH_COLUMNS, row)
}

pub fn write_evidence_tsv<W: Write>(
    writer: &mut W,
    row: &EvidenceTsvRow<'_>,
) -> Result<(), OutputError> {
    write_tsv_row(writer, &evidence_columns(), row)
}

pub fn write_summary_tsv<W: Write>(writer: &mut W, row: &SummaryTsvRow) -> Result<(), OutputError> {
    write_tsv_row(writer, &SUMMARY_COLUMNS, row)
}

pub fn write_tokenize_tsv<W: Write>(
    writer: &mut W,
    row: &TokenizeTsvRow,
) -> Result<(), OutputError> {
    write_tsv_row(writer, &TOKENIZE_COLUMNS, row)
}

pub fn write_attributes_tsv<W: Write>(
    writer: &mut W,
    row: &AttributesTsvRow,
) -> Result<(), OutputError> {
    write_tsv_row(writer, &ATTRIBUTES_COLUMNS, row)
}

pub fn write_source_tsv<W: Write>(writer: &mut W, row: &SourceTsvRow) -> Result<(), OutputError> {
    write_tsv_row(writer, &SOURCE_COLUMNS, row)
}

fn write_tsv_row<W: Write, R>(
    writer: &mut W,
    columns: &[Column<R>],
    row: &R,
) -> Result<(), OutputError> {
    for (index, column) in columns.iter().enumerate() {
        if index != 0 {
            writer.write_all(b"\t")?;
        }
        write_tsv_field(writer, &(column.value)(row))?;
    }
    writer.write_all(b"\n")?;
    Ok(())
}
