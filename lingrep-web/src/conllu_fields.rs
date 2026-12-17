use lingrep_core::corpus::conllu::annotations;
use lingrep_core::token_match::{
    AttributeKey, AttributeValueRef, ProjectedAttributeValue, TokenSequence,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

pub(crate) static RAW: LazyLock<[AttributeKey; 2]> = LazyLock::new(|| {
    ["conllu.feats", "conllu.misc"].map(|s| AttributeKey::new(s).expect("canonical CoNLL-U key"))
});

fn raw(words: &dyn TokenSequence, id: usize) -> [&[compact_str::CompactString]; 2] {
    RAW.each_ref().map(|key| match words.value_key(id, key) {
        Some(AttributeValueRef::StringSet(values)) => values,
        _ => &[],
    })
}

pub(crate) fn fields(words: &dyn TokenSequence, id: usize) -> BTreeMap<String, Value> {
    let [feats, misc] = raw(words, id);
    annotations::observed(feats, misc)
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
                let [feats, misc] = raw(&words, id);
                // Preserve lexical order when a word crosses the completion limit.
                let mut names = BTreeSet::new();
                annotations::visit_observed_keys(feats, misc, |key| {
                    names.insert(key.to_owned());
                });
                for key in names {
                    if let Some(scalar) = annotations::feature_value_key(&key)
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
    fn record(&mut self, value: AttributeValueRef<'_>, budget: &mut usize) {
        self.words += 1;
        self.set = matches!(value, AttributeValueRef::StringSet(_));
        let mut count_value = |item: &str| {
            if let Some(count) = self.values.get_mut(item) {
                *count += 1;
            } else if self.values.len() < 64 && item.len() <= 256 && *budget >= item.len() + 64 {
                *budget -= item.len() + 64;
                self.values.insert(item.to_owned(), 1);
            } else {
                self.truncated = true;
            }
        };
        match value {
            AttributeValueRef::Scalar(item) => count_value(item),
            // Bound tokens already store sorted, distinct members.
            AttributeValueRef::StringSet(items) => {
                for item in items {
                    count_value(item);
                }
            }
        }
    }
}

pub(crate) fn inventory(
    reader: &lingrep_corpus::PreparedTokenReader,
) -> Result<Inventory, lingrep_corpus::CorpusError> {
    const MAX_FIELDS: usize = 4096;
    let mut result = Inventory::default();
    let mut budget = 4 * 1024 * 1024usize;
    reader.visit_word_projection(&*RAW, |words| {
        result.words += words.len() as u64;
        for id in 0..words.len() {
            let [feats, misc] = raw(words, id);
            annotations::visit_observed_keys(feats, misc, |key| {
                if result.fields.len() <= MAX_FIELDS && !result.fields.contains_key(key) {
                    result.fields.insert(key.to_owned(), Coverage::default());
                }
            });
            if result.fields.len() > MAX_FIELDS {
                return Err(lingrep_corpus::CorpusError::Io(std::io::Error::other(
                    format!("annotation inventory exceeds {MAX_FIELDS} keys"),
                )));
            }
        }
        Ok(())
    })?;
    // Count through the query projection. A fallback can match words on which
    // the inspector shows a more specific field instead.
    let keys = result
        .fields
        .keys()
        .map(|key| AttributeKey::new(key).expect("observed annotation key"))
        .collect::<Vec<_>>();
    for keys in keys.chunks(64) {
        reader.visit_word_projection(keys, |words| {
            for key in keys {
                let field = result
                    .fields
                    .get_mut(key.as_str())
                    .expect("discovered field");
                let ordinal = words.ordinal(key).expect("projected field");
                for id in 0..words.len() {
                    if let Some(value) = words.token(id).and_then(|token| token.value(ordinal)) {
                        field.record(value, &mut budget);
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(result)
}
