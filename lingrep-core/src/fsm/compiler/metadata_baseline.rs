//! Metadata snapshot covering every definition, including `fragment` entries omitted from `matcher.patterns()`.

#![cfg(test)]

use std::collections::BTreeMap;

use serde_json::Value;

use super::limits::CompileLimits;
use super::lower::lower_document_with_stats;
use super::model::DefinitionVisibility;
use crate::fsm::PatternSource;
use crate::testing::catalogs::tracked_catalog_sources;

/// Sorts every JSON object's keys so snapshot output does not depend on whether `serde_json`'s `preserve_order` feature is enabled in a package or workspace build.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value)| (key.clone(), canonical(value)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        scalar => scalar.clone(),
    }
}

#[test]
fn repository_catalog_metadata_including_fragments() {
    let limits = CompileLimits::default();
    let baseline = tracked_catalog_sources()
        .into_iter()
        .map(|(name, text)| {
            let lowered = lower_document_with_stats(&PatternSource::named(&name, &text), &limits)
                .unwrap_or_else(|error| panic!("{name} must lower: {error}"));
            let definitions = lowered
                .program
                .definitions
                .iter()
                .map(|definition| {
                    let visibility = match definition.visibility() {
                        Some(DefinitionVisibility::Pattern) => "pattern",
                        Some(DefinitionVisibility::Fragment) => "fragment",
                        None => "lexicon",
                    };
                    let metadata = definition
                        .metadata
                        .iter()
                        .map(|(key, entry)| (key.to_string(), canonical(&entry.value).to_string()))
                        .collect::<BTreeMap<_, _>>();
                    (format!("{visibility} {}", definition.name), metadata)
                })
                .collect::<BTreeMap<_, _>>();
            (name, definitions)
        })
        .collect::<BTreeMap<_, _>>();
    insta::with_settings!({description => crate::testing::catalogs::CATALOG_PIN_HINT}, {
        insta::assert_debug_snapshot!(baseline);
    });
}
