use crate::token_match::{AttributeKey, AttributeKind, ProjectedAttributeValue as Cell};
use compact_str::CompactString;
use std::borrow::Cow;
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

fn unique<'a>(entries: &'a [impl AsRef<str>], name: &str) -> Option<&'a str> {
    let mut values = values(entries, name);
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

fn values<'a, 'b, T: AsRef<str>>(
    entries: &'a [T],
    name: &'b str,
) -> impl Iterator<Item = &'a str> + use<'a, 'b, T> {
    entries
        .iter()
        .filter_map(move |entry| entry.as_ref().strip_prefix(name)?.strip_prefix('='))
}

struct UnidicRecord<'a> {
    fields: [Cow<'a, str>; 10],
    packed: bool,
}

impl UnidicRecord<'_> {
    fn scalar(&self, index: usize) -> Option<&str> {
        if self.packed && index < 8 {
            return None;
        }
        self.fields
            .get(index)
            .filter(|v| !v.is_empty())
            .map(AsRef::as_ref)
    }

    fn components(&self, index: usize) -> Vec<CompactString> {
        if !self.packed || index >= 8 {
            return Vec::new();
        }
        self.fields[index]
            .split(';')
            .filter(|s| !s.is_empty())
            .map(CompactString::new)
            .collect()
    }
}

fn unidic(entries: &[impl AsRef<str>]) -> Option<UnidicRecord<'_>> {
    let mut rest = unique(entries, "UnidicInfo")?;
    let mut fields = [const { Cow::Borrowed("") }; 10];
    for (i, field) in fields.iter_mut().enumerate() {
        if i > 0 {
            rest = rest.strip_prefix(',')?;
        }
        if let Some(quoted) = rest.strip_prefix('"') {
            let (first, mut after) = quoted.split_once('"')?;
            *field = Cow::Borrowed(first);
            while let Some(more) = after.strip_prefix('"') {
                let (text, tail) = more.split_once('"')?;
                field.to_mut().push('"');
                field.to_mut().push_str(text);
                after = tail;
            }
            rest = after;
        } else {
            let (value, after) = rest.split_at(rest.find(',').unwrap_or(rest.len()));
            if value.contains('"') {
                return None;
            }
            *field = Cow::Borrowed(value);
            rest = after;
        }
    }
    if !rest.is_empty() {
        return None;
    }
    let packed = fields[0].contains(';') && !fields[..8].iter().any(|f| f.contains("\\;"));
    if packed {
        let size = fields[0].split(';').count();
        if !fields[..8]
            .iter()
            .all(|field| field.split(';').count() == size)
        {
            return None;
        }
    } else if fields[..8].iter().any(|f| f.contains(';') && f != ";") {
        return None;
    }
    Some(UnidicRecord { fields, packed })
}

fn morphemes(entries: &[impl AsRef<str>]) -> Option<(&str, &str)> {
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

pub struct AnnotationRow<'a, T = CompactString> {
    entries: &'a [T],
    record: std::cell::OnceCell<Option<UnidicRecord<'a>>>,
}

impl<'a> AnnotationRow<'a> {
    pub fn new(entries: &'a [CompactString]) -> Self {
        Self {
            entries,
            record: std::cell::OnceCell::new(),
        }
    }
}

impl<'a> AnnotationRow<'a, &'a str> {
    pub fn borrowed(entries: &'a [&'a str]) -> Self {
        Self {
            entries,
            record: std::cell::OnceCell::new(),
        }
    }
}

impl<T: AsRef<str>> AnnotationRow<'_, T> {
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

    fn decode_row(&self, row: &AnnotationRow<'_, impl AsRef<str>>) -> Cell {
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
            Self::Components(i) => {
                Cell::StringSet(record().map_or_else(Vec::new, |r| r.components(*i)))
            }
            Self::Unidic(i) => {
                Cell::Scalar(record().and_then(|r| r.scalar(*i)).map(CompactString::new))
            }
            Self::Pairs => pairs(morphemes(entries)),
            Self::Segments | Self::Glosses => {
                Cell::string_set(morphemes(entries).into_iter().flat_map(|(s, g)| {
                    { if *self == Self::Segments { s } else { g } }.split(['-', '='])
                }))
            }
        }
    }
}

enum Observations<'a> {
    Keys(&'a mut dyn FnMut(&str)),
    Values(&'a mut BTreeMap<String, Cell>),
}

impl Observations<'_> {
    fn insert(&mut self, key: &str, value: impl FnOnce() -> Cell) {
        match self {
            Self::Keys(visit) => visit(key),
            Self::Values(fields) => {
                fields.insert(key.to_owned(), value());
            }
        }
    }
}

/// Visits the keys from [`observed`] in discovery order. Names can repeat.
pub fn visit_observed_keys(
    features: &[CompactString],
    misc: &[CompactString],
    mut visit: impl FnMut(&str),
) {
    observe(features, misc, Observations::Keys(&mut visit));
}

pub fn observed(features: &[CompactString], misc: &[CompactString]) -> BTreeMap<String, Cell> {
    let mut fields = BTreeMap::new();
    observe(features, misc, Observations::Values(&mut fields));
    fields
}

fn observe(features: &[CompactString], misc: &[CompactString], mut fields: Observations<'_>) {
    let mut remaining = Vec::new();
    for raw in features {
        if let Some((name, value)) = raw.split_once('=')
            && let Ok(key) = AttributeKey::new(format!("feat.{name}"))
        {
            fields.insert(key.as_str(), || Cell::string_set(value.split(',')));
        } else {
            remaining.push(raw.clone());
        }
    }
    if !remaining.is_empty() {
        fields.insert("conllu.feats", || Cell::StringSet(remaining));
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
            fields.insert(key.as_str(), || {
                if values.len() == 1 {
                    Cell::scalar(values[0])
                } else {
                    Cell::string_set(values)
                }
            });
        } else {
            raw.extend(
                values
                    .iter()
                    .map(|v| CompactString::new(format!("{name}={v}"))),
            );
        }
    }
    if !raw.is_empty() {
        fields.insert("conllu.misc", || Cell::StringSet(raw));
    }
    if let Some(record) = decoded {
        for (i, key) in UNIDIC.into_iter().enumerate() {
            if let Some(value) = record.scalar(i) {
                fields.insert(key, || Cell::scalar(value));
            } else {
                let values = record.components(i);
                if !values.is_empty() {
                    fields.insert(&key.replacen("unidic.", "suw.", 1), || {
                        Cell::StringSet(values)
                    });
                }
            }
        }
    }
    if let Some((segments, glosses)) = aligned {
        fields.insert("morph.pair", || pairs(aligned));
        for (key, value) in [("morph.segment", segments), ("morph.gloss", glosses)] {
            fields.insert(key, || Cell::string_set(value.split(['-', '='])));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    #[test]
    fn key_discovery_agrees_with_inspection_for_fallbacks_and_packed_fields() {
        let feats = ["Number=Plur,Sing", "Unknown", "Person[psor]=3"].map(CompactString::new);
        let misc = [
            "Flag",
            "Lang=en",
            "Lang=fr",
            "MSeg=bye-bye",
            "MGloss=bye-bye",
            "UnidicInfo=ア;イ,亜;井,亜;井,亜;井,ア;イ,;,;,ア;イ,アイ,亜井",
        ]
        .map(CompactString::new);
        let mut keys = std::collections::BTreeSet::new();
        visit_observed_keys(&feats, &misc, |key| {
            keys.insert(key.to_owned());
        });
        assert_eq!(keys, observed(&feats, &misc).into_keys().collect());
    }

    #[test]
    fn quoted_and_empty_fields_preserve_csv_boundaries() {
        let entries = [CompactString::new(
            r#"UnidicInfo="猫,ねこ","a""b",,,;,a,b,c,,猫"#,
        )];
        let row = AnnotationRow::new(&entries);
        for (i, expected) in [(0, "猫,ねこ"), (1, "a\"b"), (4, ";"), (9, "猫")] {
            assert_eq!(row.decode(&Annotation::Unidic(i)), Cell::scalar(expected));
        }
        assert_eq!(row.decode(&Annotation::Unidic(8)), Cell::Scalar(None));
        for bad in [
            "a,b,c,d,e,f,g,h,i",
            "a,b,c,d,e,f,g,h,i,j,",
            "a,b,c,d,e,f,g,h,i,j\"",
        ] {
            let entries = [CompactString::new(format!("UnidicInfo={bad}"))];
            assert_eq!(Annotation::Unidic(0).decode(&entries), Cell::Scalar(None));
        }
    }

    proptest! {
        #[test]
        fn ordinary_unidic_fields_roundtrip(fields in prop::array::uniform10("[a-z猫、 ]{0,30}")) {
            let entries = [CompactString::new(format!("UnidicInfo={}", fields.join(",")))];
            let row = AnnotationRow::new(&entries);
            for (i, value) in fields.iter().enumerate() {
                let expected = (!value.is_empty()).then(|| CompactString::new(value));
                prop_assert_eq!(row.decode(&Annotation::Unidic(i)), Cell::Scalar(expected));
            }
        }
    }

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
