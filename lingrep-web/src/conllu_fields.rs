use lingrep_core::token_match::{
    AttributeKey, AttributeValueRef, ProjectedAttributeValue, TokenSequence,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

pub(crate) static RAW: LazyLock<[AttributeKey; 2]> = LazyLock::new(|| {
    ["conllu.feats", "conllu.misc"].map(|s| AttributeKey::new(s).expect("canonical CoNLL-U key"))
});

pub(crate) fn fields(words: &dyn TokenSequence, id: usize) -> BTreeMap<String, Value> {
    let [feats, misc] = RAW.each_ref().map(|key| match words.value_key(id, key) {
        Some(AttributeValueRef::StringSet(values)) => values,
        _ => &[],
    });
    lingrep_core::corpus::conllu::annotations::observed(feats, misc)
        .into_iter()
        .filter_map(|(key, value)| {
            let value = match value {
                ProjectedAttributeValue::Scalar(v) => Value::String(v?.to_string()),
                ProjectedAttributeValue::StringSet(values) => Value::Array(
                    values
                        .into_iter()
                        .map(|s| Value::String(s.to_string()))
                        .collect(),
                ),
            };
            Some((key, value))
        })
        .collect()
}

pub(crate) fn sample(reader: &lingrep_corpus::PreparedTokenReader) -> Vec<String> {
    let mut keys = BTreeSet::new();
    let count = reader.sentence_count();
    for i in 0..count.min(12) {
        let ordinal = i * (count - 1) / count.min(12).saturating_sub(1).max(1);
        if let Ok(Some(words)) = reader.sentence_projection_bounded(ordinal, &*RAW, 128 * 1024) {
            for id in 0..words.len() {
                for key in fields(&words, id).into_keys() {
                    if let Some(scalar) =
                        lingrep_core::corpus::conllu::annotations::feature_value_key(&key)
                        && keys.len() < 255
                    {
                        keys.insert(scalar.to_string());
                    }
                    keys.insert(key);
                    if keys.len() >= 256 {
                        return keys.into_iter().collect();
                    }
                }
            }
        }
    }
    keys.into_iter().collect()
}

#[derive(Default, serde::Serialize)]
pub(crate) struct Inventory {
    words: u64,
    fields: BTreeMap<String, Coverage>,
}

#[derive(Default, serde::Serialize)]
struct Coverage {
    words: u64,
    set: bool,
    values: BTreeMap<String, u64>,
    truncated: bool,
}

impl Coverage {
    fn record<'a>(
        &mut self,
        values: impl IntoIterator<Item = &'a str>,
        set: bool,
        budget: &mut usize,
    ) {
        self.words += 1;
        self.set = set;
        for item in values.into_iter().collect::<BTreeSet<_>>() {
            if let Some(count) = self.values.get_mut(item) {
                *count += 1;
            } else if self.values.len() < 64 && item.len() <= 256 && *budget >= item.len() + 64 {
                *budget -= item.len() + 64;
                self.values.insert(item.to_owned(), 1);
            } else {
                self.truncated = true;
            }
        }
    }
}

pub(crate) fn inventory(
    reader: &lingrep_corpus::PreparedTokenReader,
) -> Result<Inventory, lingrep_corpus::CorpusError> {
    let mut result = Inventory::default();
    let mut budget = 4 * 1024 * 1024usize;
    let mut discovered = BTreeSet::new();
    reader.visit_word_projection(&*RAW, |words| {
        result.words += words.len() as u64;
        for id in 0..words.len() {
            for key in fields(words, id).into_keys() {
                discovered.insert(AttributeKey::new(key).expect("observed annotation key"));
                if discovered.len() > 4096 {
                    return Err(lingrep_corpus::CorpusError::Io(std::io::Error::other(
                        "annotation inventory exceeds 4096 keys",
                    )));
                }
            }
        }
        Ok(())
    })?;
    // Count through the query projection. A fallback can match words on which
    // the inspector shows a more specific field instead.
    for keys in discovered.into_iter().collect::<Vec<_>>().chunks(64) {
        for key in keys {
            result.fields.insert(key.to_string(), Coverage::default());
        }
        reader.visit_word_projection(keys, |words| {
            for key in keys {
                let field = result
                    .fields
                    .get_mut(key.as_str())
                    .expect("discovered field");
                for id in 0..words.len() {
                    match words.value_key(id, key) {
                        Some(AttributeValueRef::Scalar(v)) => field.record([v], false, &mut budget),
                        Some(AttributeValueRef::StringSet(items)) if !items.is_empty() => field
                            .record(
                                items.iter().map(compact_str::CompactString::as_str),
                                true,
                                &mut budget,
                            ),
                        _ => {}
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(result)
}
