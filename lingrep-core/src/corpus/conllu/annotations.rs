use crate::token_match::{AttributeKey, AttributeKind, ProjectedAttributeValue as Cell};
use compact_str::CompactString;
use std::collections::BTreeMap;

const UNIDIC: [&str; 10] = [
    "unidic.lform",
    "unidic.lemma",
    "unidic.orth",
    "unidic.orthbase",
    "unidic.pron",
    "unidic.pronbase",
    "unidic.form",
    "unidic.formbase",
    "luw.reading",
    "luw.lemma",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Annotation {
    Feature(String),
    FeatureValue(String),
    Misc(String),
    Members(String),
    Unidic(usize),
    Components(usize),
    Segments,
    Glosses,
    Pairs,
}

fn misc_name(suffix: &str) -> Option<String> {
    if let Some(hex) = suffix.strip_prefix("raw.x") {
        if !hex.is_ascii() || hex.is_empty() || !hex.len().is_multiple_of(2) {
            return None;
        }
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
            .collect::<Option<Vec<_>>>()?;
        let name = String::from_utf8(bytes).ok()?;
        return (!name.contains(['=', '|']) && misc_suffix(&name) == suffix).then_some(name);
    }
    let mut name = String::new();
    for part in suffix.split('.') {
        let mut chars = part.chars();
        name.push(chars.next()?.to_ascii_uppercase());
        name.extend(chars);
    }
    Some(name)
}

fn misc_suffix(name: &str) -> String {
    use std::fmt::Write;
    let mut suffix = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !suffix.is_empty() {
            suffix.push('.');
        }
        suffix.push(c.to_ascii_lowercase());
    }
    if name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.bytes().all(|b| b.is_ascii_alphanumeric())
        && !suffix.starts_with("raw.x")
        && suffix.len() <= AttributeKey::MAX_BYTES - 8
    {
        return suffix;
    }
    let mut hex = String::from("raw.x");
    for byte in name.bytes() {
        write!(hex, "{byte:02x}").expect("writing to String is infallible");
    }
    hex
}

fn unique<'a>(entries: &'a [CompactString], name: &str) -> Option<&'a str> {
    let mut values = values(entries, name);
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

fn values<'a, 'b>(
    entries: &'a [CompactString],
    name: &'b str,
) -> impl Iterator<Item = &'a str> + use<'a, 'b> {
    entries
        .iter()
        .filter_map(move |entry| entry.strip_prefix(name)?.strip_prefix('='))
}

struct UnidicRecord {
    fields: [CompactString; 10],
    components: Option<[Vec<CompactString>; 8]>,
}

fn unidic(entries: &[CompactString]) -> Option<UnidicRecord> {
    let mut rest = unique(entries, "UnidicInfo")?;
    let mut fields = std::array::from_fn(|_| CompactString::default());
    for (i, field) in fields.iter_mut().enumerate() {
        if i > 0 {
            rest = rest.strip_prefix(',')?;
        }
        if let Some(mut quoted) = rest.strip_prefix('"') {
            loop {
                let (text, after) = quoted.split_once('"')?;
                field.push_str(text);
                if let Some(more) = after.strip_prefix('"') {
                    field.push('"');
                    quoted = more;
                } else {
                    rest = after;
                    break;
                }
            }
        } else {
            let (value, after) = rest.split_at(rest.find(',').unwrap_or(rest.len()));
            if value.contains('"') {
                return None;
            }
            field.push_str(value);
            rest = after;
        }
    }
    if !rest.is_empty() {
        return None;
    }
    let mut components = None;
    if fields[0].contains(';') && !fields[..8].iter().any(|f| f.contains("\\;")) {
        let size = fields[0].split(';').count();
        if !fields[..8]
            .iter()
            .all(|field| field.split(';').count() == size)
        {
            return None;
        }
        components = Some(std::array::from_fn(|i| {
            fields[i]
                .split(';')
                .filter(|s| !s.is_empty())
                .map(CompactString::new)
                .collect()
        }));
        fields[..8].fill(CompactString::default());
    } else if fields[..8].iter().any(|f| f.contains(';') && f != ";") {
        return None;
    }
    Some(UnidicRecord { fields, components })
}

fn morphemes(entries: &[CompactString]) -> Option<(&str, &str)> {
    let segments = unique(entries, "MSeg")?;
    let glosses = unique(entries, "MGloss")?;
    if segments.split(['-', '=']).any(str::is_empty)
        || glosses.split(['-', '=']).any(str::is_empty)
        || !segments.matches(['-', '=']).eq(glosses.matches(['-', '=']))
    {
        return None;
    }
    Some((segments, glosses))
}

fn pairs(aligned: Option<(&str, &str)>) -> Cell {
    Cell::string_set(aligned.into_iter().flat_map(|(s, g)| {
        s.split(['-', '='])
            .zip(g.split(['-', '=']))
            .map(|(segment, gloss)| {
                let segment = segment.replace('\\', "\\\\").replace(':', "\\:");
                format!("{segment}:{gloss}")
            })
    }))
}

pub fn feature_value_key(feature: &str) -> Option<AttributeKey> {
    let name = feature.strip_prefix("feat.")?;
    let key = match name.split_once('[') {
        Some((base, layer)) => format!("layer.{}.{}", layer.strip_suffix(']')?, misc_suffix(base)),
        None => format!("featvalue.{}", misc_suffix(name)),
    };
    AttributeKey::new(key).ok()
}

pub struct AnnotationRow<'a> {
    entries: &'a [CompactString],
    record: std::cell::OnceCell<Option<UnidicRecord>>,
}

impl<'a> AnnotationRow<'a> {
    pub fn new(entries: &'a [CompactString]) -> Self {
        Self {
            entries,
            record: std::cell::OnceCell::new(),
        }
    }

    pub fn decode(&self, field: &Annotation) -> Cell {
        field.decode_row(self)
    }
}

impl Annotation {
    pub(crate) fn parse(key: &AttributeKey) -> Option<Self> {
        let key = key.as_str();
        let (namespace, suffix) = key.split_once('.')?;
        Some(match (namespace, suffix) {
            ("morph", "segment") => Self::Segments,
            ("morph", "gloss") => Self::Glosses,
            ("morph", "pair") => Self::Pairs,
            ("suw", name) => Self::Components(
                UNIDIC[..8]
                    .iter()
                    .position(|k| k.strip_prefix("unidic.") == Some(name))?,
            ),
            ("feat", name) => Self::Feature(name.to_owned()),
            ("featvalue", name) => Self::FeatureValue(misc_name(name)?),
            ("layer", path) => {
                let (layer, name) = path.split_once('.')?;
                Self::FeatureValue(format!("{}[{layer}]", misc_name(name)?))
            }
            ("misc", name) => Self::Misc(misc_name(name)?),
            ("miscset", name) => Self::Members(misc_name(name)?),
            _ => Self::Unidic(UNIDIC.iter().position(|k| *k == key)?),
        })
    }

    pub fn source(&self) -> &'static str {
        if matches!(self, Self::Feature(_) | Self::FeatureValue(_)) {
            "conllu.feats"
        } else {
            "conllu.misc"
        }
    }

    pub fn kind(&self) -> AttributeKind {
        match self {
            Self::FeatureValue(_) | Self::Misc(_) | Self::Unidic(_) => AttributeKind::Scalar,
            _ => AttributeKind::StringSet,
        }
    }

    pub fn decode(&self, entries: &[CompactString]) -> Cell {
        AnnotationRow::new(entries).decode(self)
    }

    fn decode_row(&self, row: &AnnotationRow<'_>) -> Cell {
        let entries = row.entries;
        let record = || row.record.get_or_init(|| unidic(entries)).as_ref();
        match self {
            Self::Feature(name) => {
                Cell::string_set(values(entries, name).flat_map(|v| v.split(',')))
            }
            Self::FeatureValue(name) | Self::Misc(name) => {
                Cell::Scalar(unique(entries, name).map(CompactString::new))
            }
            Self::Members(name) => Cell::string_set(values(entries, name)),
            Self::Components(i) => Cell::StringSet(
                record()
                    .and_then(|r| r.components.as_ref()?.get(*i))
                    .cloned()
                    .unwrap_or_default(),
            ),
            Self::Unidic(i) => Cell::Scalar(
                record()
                    .and_then(|r| r.fields.get(*i))
                    .filter(|v| !v.is_empty())
                    .cloned(),
            ),
            Self::Pairs => pairs(morphemes(entries)),
            Self::Segments | Self::Glosses => {
                Cell::string_set(morphemes(entries).into_iter().flat_map(|(s, g)| {
                    { if *self == Self::Segments { s } else { g } }.split(['-', '='])
                }))
            }
        }
    }
}

pub fn observed(features: &[CompactString], misc: &[CompactString]) -> BTreeMap<String, Cell> {
    let mut fields = BTreeMap::new();
    let mut remaining = Vec::new();
    for raw in features {
        if let Some((name, value)) = raw.split_once('=')
            && let Ok(key) = AttributeKey::new(format!("feat.{name}"))
        {
            fields.insert(key.to_string(), Cell::string_set(value.split(',')));
        } else {
            remaining.push(raw.clone());
        }
    }
    if !remaining.is_empty() {
        fields.insert("conllu.feats".into(), Cell::StringSet(remaining));
    }
    let decoded = unidic(misc);
    let aligned = morphemes(misc);
    let mut names = BTreeMap::<&str, Vec<&str>>::new();
    let mut raw = Vec::new();
    for entry in misc {
        if let Some((name, value)) = entry.split_once('=')
            && !name.is_empty()
            && name.len() <= AttributeKey::MAX_BYTES
        {
            if (name == "UnidicInfo" && decoded.is_some())
                || (matches!(name, "MSeg" | "MGloss") && aligned.is_some())
            {
                continue;
            }
            names.entry(name).or_default().push(value);
        } else {
            raw.push(entry.clone());
        }
    }
    for (name, mut values) in names {
        values.sort_unstable();
        values.dedup();
        let suffix = misc_suffix(name);
        let prefix = if values.len() == 1 { "misc" } else { "miscset" };
        if let Ok(key) = AttributeKey::new(format!("{prefix}.{suffix}")) {
            fields.insert(
                key.to_string(),
                if values.len() == 1 {
                    Cell::scalar(values[0])
                } else {
                    Cell::string_set(values)
                },
            );
        } else {
            raw.extend(
                values
                    .iter()
                    .map(|v| CompactString::new(format!("{name}={v}"))),
            );
        }
    }
    if !raw.is_empty() {
        fields.insert("conllu.misc".into(), Cell::StringSet(raw));
    }
    if let Some(record) = decoded {
        if let Some(parts) = record.components {
            for (key, values) in UNIDIC.into_iter().zip(parts) {
                if !values.is_empty() {
                    fields.insert(key.replacen("unidic.", "suw.", 1), Cell::StringSet(values));
                }
            }
        }
        for (key, value) in UNIDIC.into_iter().zip(record.fields) {
            if !value.is_empty() {
                fields.insert(key.into(), Cell::scalar(value));
            }
        }
    }
    if let Some((segments, glosses)) = aligned {
        fields.insert("morph.pair".into(), pairs(aligned));
        for (key, value) in [("morph.segment", segments), ("morph.gloss", glosses)] {
            fields.insert(key.into(), Cell::string_set(value.split(['-', '='])));
        }
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn misc_names_roundtrip(name in "[a-zA-Z0-9_.:-]{1,48}") {
            prop_assert_eq!(misc_name(&misc_suffix(&name)),Some(name));
        }
    }

    #[test]
    fn packed_units_require_aligned_components() {
        let aligned = ["UnidicInfo=ア;イ,亜;井,亜;井,亜;井,ア;イ,;,;,ア;イ,アイ,亜井".into()];
        let fields = observed(&[], &aligned);
        assert_eq!(fields["suw.lemma"], Cell::string_set(["亜", "井"]));
        assert!(!fields.contains_key("unidic.lemma"));
        assert_eq!(
            Annotation::parse(&AttributeKey::new("suw.lemma").unwrap())
                .unwrap()
                .decode(&aligned),
            fields["suw.lemma"]
        );
        assert_eq!(fields["luw.lemma"], Cell::scalar("亜井"));
        let broken = ["UnidicInfo=ア;イ,亜;井,亜,亜;井,ア;イ,;,;,ア;イ,アイ,亜井".into()];
        let fields = observed(&[], &broken);
        assert_eq!(fields.len(), 1);
        assert!(fields.contains_key("misc.unidic.info"));
    }

    #[test]
    fn preserve_case_repeated_names_and_embedded_equals() {
        let entries = ["Lang=a=b", "lang=other", "Flag", "Key=x", "Key=y"].map(CompactString::new);
        let found = observed(&[], &entries);
        assert_eq!(found["misc.lang"], Cell::scalar("a=b"));
        assert_eq!(found["misc.raw.x6c616e67"], Cell::scalar("other"));
        assert_eq!(found["miscset.key"], Cell::string_set(["x", "y"]));
        assert!(!found.contains_key("misc.key"));
        assert!(!found.contains_key("misc.flag"));
    }

    #[test]
    fn decode_csv_and_validate_component_boundaries() {
        let entries = [CompactString::new(r#"UnidicInfo=,，,",",",",,,,,,，"#)];
        assert_eq!(
            observed(&[], &entries)["unidic.orthbase"],
            Cell::scalar(",")
        );
        for invalid in ["UnidicInfo=a,b", "UnidicInfo=a,b,c,d,e,f,g,h,i,\"j"] {
            let found = observed(&[], &[invalid.into()]);
            assert_eq!(found.len(), 1);
            assert!(found.contains_key("misc.unidic.info"));
        }
        let entries = ["MSeg=a-b=c", "MGloss=A=B-C"].map(CompactString::new);
        assert!(!observed(&[], &entries).contains_key("morph.segment"));
        assert_eq!(
            Annotation::Pairs.decode(&entries),
            Cell::StringSet(Vec::new())
        );
        let escaped = [r"MSeg=a:b=c", "MGloss=x=y:z"].map(CompactString::new);
        assert_eq!(
            Annotation::Pairs.decode(&escaped),
            Cell::string_set([r"a\:b:x", "c:y:z"])
        );
    }
}
