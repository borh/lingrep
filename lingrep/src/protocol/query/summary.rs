use crate::summary::{AggregationGroup, SummaryPartition, SummaryRow};

use super::{ProtocolKeyField, QueryEnvelope, QueryEvent, SummaryData, SummaryGroupData};

pub(crate) fn write_summary_json(
    lines: &mut Vec<u8>,
    pattern: &str,
    row: &mut SummaryRow,
) -> serde_json::Result<()> {
    let AggregationGroup::Key(fields) = &mut row.group else {
        let event = QueryEvent::Summary(take_summary_data(pattern, row));
        return serde_json::to_writer(lines, &QueryEnvelope::new(event));
    };
    write_key_summary_head(lines, pattern, row.partition)?;
    for (index, field) in std::mem::take(fields).into_iter().enumerate() {
        write_key_field_head(lines, index, field.name.as_str())?;
        serde_json::to_writer(&mut *lines, &field.value)?;
        lines.push(b'}');
    }
    write_key_summary_tail(lines, row.partition, row.count, row.rank)
}

/// Appends a key-group summary line up to the first field of its key.
pub(crate) fn write_key_summary_head(
    lines: &mut Vec<u8>,
    pattern: &str,
    partition: SummaryPartition,
) -> serde_json::Result<()> {
    lines.extend_from_slice(br#"{"schema":"#);
    serde_json::to_writer(&mut *lines, crate::protocol::query::SCHEMA)?;
    lines.extend_from_slice(br#","type":"summary","data":{"pattern":"#);
    serde_json::to_writer(&mut *lines, pattern)?;
    if let Some(document) = partition.document_ordinal() {
        lines.extend_from_slice(br#","document":"#);
        serde_json::to_writer(&mut *lines, &document)?;
    }
    lines.extend_from_slice(br#","group":{"kind":"key","fields":["#);
    Ok(())
}

/// Appends the key field at `index` up to its value. The caller appends the
/// value as a JSON string and then `}`.
pub(crate) fn write_key_field_head(
    lines: &mut Vec<u8>,
    index: usize,
    name: &str,
) -> serde_json::Result<()> {
    if index != 0 {
        lines.push(b',');
    }
    lines.extend_from_slice(br#"{"kind":"scalar","name":"#);
    serde_json::to_writer(&mut *lines, name)?;
    lines.extend_from_slice(br#","value":"#);
    Ok(())
}

/// Appends the rest of a key-group summary line after its last field.
pub(crate) fn write_key_summary_tail(
    lines: &mut Vec<u8>,
    partition: SummaryPartition,
    count: u64,
    rank: u64,
) -> serde_json::Result<()> {
    lines.extend_from_slice(b"]}");
    if let Some(width) = partition.token_width() {
        lines.extend_from_slice(br#","token_width":"#);
        serde_json::to_writer(&mut *lines, &width)?;
    }
    lines.extend_from_slice(br#","count":"#);
    serde_json::to_writer(&mut *lines, &count)?;
    lines.extend_from_slice(br#","rank":"#);
    serde_json::to_writer(&mut *lines, &rank)?;
    lines.extend_from_slice(b"}}");
    Ok(())
}

pub(crate) fn take_summary_data(pattern: &str, row: &mut SummaryRow) -> SummaryData {
    SummaryData {
        pattern: pattern.to_owned(),
        document: row.partition.document_ordinal(),
        token_width: row.partition.token_width(),
        group: match &mut row.group {
            AggregationGroup::Surface(value) => SummaryGroupData::Surface {
                value: std::mem::take(value),
            },
            AggregationGroup::Unit(value) => SummaryGroupData::Unit {
                value: std::mem::take(value),
            },
            AggregationGroup::Term(value) => SummaryGroupData::Term {
                value: std::mem::take(value),
            },
            AggregationGroup::Key(fields) => SummaryGroupData::Key {
                fields: std::mem::take(fields)
                    .into_iter()
                    .map(|field| ProtocolKeyField::Scalar {
                        name: field.name.into_string(),
                        value: field.value,
                    })
                    .collect(),
            },
            AggregationGroup::LexicalKey(fields) => SummaryGroupData::Key {
                fields: std::mem::take(fields)
                    .into_iter()
                    .map(|field| match field.value {
                        lingrep_core::fsm::LexicalProjectedKeyValue::Scalar(value) => {
                            ProtocolKeyField::Scalar {
                                name: field.name.into_string(),
                                value,
                            }
                        }
                        lingrep_core::fsm::LexicalProjectedKeyValue::Segments(values) => {
                            ProtocolKeyField::List {
                                name: field.name.into_string(),
                                values,
                            }
                        }
                    })
                    .collect(),
            },
        },
        count: row.count,
        rank: row.rank,
    }
}
