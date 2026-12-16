use crate::summary::{AggregationGroup, SummaryRow};

use super::{ProtocolKeyField, QueryEnvelope, QueryEvent, SummaryData, SummaryGroupData};

// Scalar keys repeat the same JSON structure for every field. Keep dynamic
// strings with serde_json and avoid allocating an owned protocol row.
pub(crate) fn write_summary_json(
    lines: &mut Vec<u8>,
    pattern: &str,
    row: &mut SummaryRow,
) -> serde_json::Result<()> {
    let AggregationGroup::Key(fields) = &mut row.group else {
        let event = QueryEvent::Summary(take_summary_data(pattern, row));
        return serde_json::to_writer(lines, &QueryEnvelope::new(event));
    };
    lines.extend_from_slice(br#"{"schema":"#);
    serde_json::to_writer(&mut *lines, crate::protocol::query::SCHEMA)?;
    lines.extend_from_slice(br#","type":"summary","data":{"pattern":"#);
    serde_json::to_writer(&mut *lines, pattern)?;
    if let Some(document) = row.partition.document_ordinal() {
        lines.extend_from_slice(br#","document":"#);
        serde_json::to_writer(&mut *lines, &document)?;
    }
    lines.extend_from_slice(br#","group":{"kind":"key","fields":["#);
    for (index, field) in std::mem::take(fields).into_iter().enumerate() {
        if index != 0 {
            lines.push(b',');
        }
        lines.extend_from_slice(br#"{"kind":"scalar","name":"#);
        serde_json::to_writer(&mut *lines, field.name.as_str())?;
        lines.extend_from_slice(br#","value":"#);
        serde_json::to_writer(&mut *lines, &field.value)?;
        lines.push(b'}');
    }
    lines.extend_from_slice(b"]}");
    if let Some(width) = row.partition.token_width() {
        lines.extend_from_slice(br#","token_width":"#);
        serde_json::to_writer(&mut *lines, &width)?;
    }
    lines.extend_from_slice(br#","count":"#);
    serde_json::to_writer(&mut *lines, &row.count)?;
    lines.extend_from_slice(br#","rank":"#);
    serde_json::to_writer(&mut *lines, &row.rank)?;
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
