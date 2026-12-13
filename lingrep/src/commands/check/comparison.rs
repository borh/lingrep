use std::collections::BTreeMap;

use lingrep_core::fsm::{Containment, PatternBody, PatternPolicy, WitnessValue};
use lingrep_corpus::word_vectors::VectorTable;

use crate::catalog_input::{CatalogInput, CatalogSource, LoadedCatalog, compile, load};
use crate::error::CliError;
use crate::protocol::check::{DuplicateSite, EquivalenceData, SourceLocation};
use crate::protocol::query::SourceSpan;

fn bodies(catalog: &LoadedCatalog) -> Result<BTreeMap<String, PatternBody>, CliError> {
    catalog
        .output
        .no_match
        .pattern_bodies()
        .map_err(|error| CliError::CatalogCompile {
            error,
            source_text: catalog.source.text.clone(),
        })
}

fn only_pattern(catalog: &LoadedCatalog) -> Result<&str, CliError> {
    let mut patterns = catalog.output.matcher.patterns().keys();
    match (patterns.next(), patterns.next()) {
        (Some(name), None) => Ok(name.as_str()),
        _ => Err(CliError::InvalidArgs(
            "each side of --equivalent must have exactly one emitting pattern".into(),
        )),
    }
}

pub(super) fn equivalent(
    catalog: &LoadedCatalog,
    args: &[String],
    inline: bool,
    table: Option<&VectorTable>,
) -> Result<Option<EquivalenceData>, CliError> {
    let other;
    let (left, right, rhs) = match args {
        [] => return Ok(None),
        [expression] if inline => {
            other = compile(
                load(&CatalogInput::Inline(expression.clone()))?,
                table,
                false,
            )?;
            (only_pattern(catalog)?, only_pattern(&other)?, &other)
        }
        [left, right] => (left.as_str(), right.as_str(), catalog),
        _ => {
            return Err(CliError::InvalidArgs(
                "use --equivalent NAME NAME or --pattern EXPR --equivalent EXPR".into(),
            ));
        }
    };
    let primary = bodies(catalog)?;
    let secondary = if args.len() == 1 {
        Some(bodies(rhs)?)
    } else {
        None
    };
    let missing = |name: &str| CliError::InvalidArgs(format!("unknown emitting pattern `{name}`"));
    let a = primary.get(left).ok_or_else(|| missing(left))?;
    let b = secondary
        .as_ref()
        .unwrap_or(&primary)
        .get(right)
        .ok_or_else(|| missing(right))?;
    let same_policy = catalog.output.matcher.catalog_policy().get(left)
        == rhs.output.matcher.catalog_policy().get(right);
    if a == b && same_policy {
        return Ok(Some(EquivalenceData::Equivalent));
    }

    let mut unknown = None;
    for (side, from, name, to, target) in [
        ("left", catalog, left, rhs, right),
        ("right", rhs, right, catalog, left),
    ] {
        match from
            .output
            .no_match
            .containment_against(name, &to.output.no_match, target)
        {
            Containment::Distinguished { tokens, span } => {
                let tokens = tokens
                    .into_iter()
                    .map(|token| {
                        token
                            .attributes
                            .into_iter()
                            .map(|attr| {
                                let value = match attr.value {
                                    WitnessValue::Named(s) | WitnessValue::Unnamed(s) => {
                                        serde_json::Value::String(s.into_string())
                                    }
                                    WitnessValue::Set(values) => serde_json::json!(values),
                                };
                                (attr.key.pattern_key().to_owned(), value)
                            })
                            .collect()
                    })
                    .collect();
                return Ok(Some(EquivalenceData::Different {
                    side: side.into(),
                    tokens,
                    span: [span.start as u64, span.end as u64],
                }));
            }
            Containment::NotDecided { construct } => unknown = Some(construct),
            Containment::UnknownDefinition => unknown = Some("unresolved definition"),
            Containment::Contained => {}
        }
    }
    if !same_policy || !a.span_only || !b.span_only {
        unknown.get_or_insert(
            "span equality cannot establish equal captures, bindings or pattern policies",
        );
    }
    Ok(Some(match unknown {
        None => EquivalenceData::Equivalent,
        Some(reason) => EquivalenceData::Unknown {
            reason: reason.into(),
        },
    }))
}

pub(super) fn duplicates(
    primary: &LoadedCatalog,
    others: Vec<CatalogSource>,
    table: Option<&VectorTable>,
) -> Result<Vec<Vec<DuplicateSite>>, CliError> {
    type PolicyGroup = (Option<PatternPolicy>, Vec<DuplicateSite>);
    #[expect(
        clippy::mutable_key_type,
        reason = "AttrValueType orders regexes by immutable source text, independent of their caches"
    )]
    let mut groups: BTreeMap<PatternBody, Vec<PolicyGroup>> = BTreeMap::new();
    let mut collect = |catalog: &LoadedCatalog| -> Result<(), CliError> {
        let mut bodies = bodies(catalog)?;
        for definition in catalog.authored_definitions()? {
            let Some(body) = bodies.remove(&definition.name) else {
                continue;
            };
            let policy = catalog
                .output
                .matcher
                .catalog_policy()
                .get(&definition.name);
            let site = DuplicateSite {
                name: definition.name,
                location: SourceLocation {
                    source_file: definition.source_file,
                    source_span: SourceSpan {
                        start: definition.source_span.start,
                        end: definition.source_span.end,
                    },
                },
            };
            let variants = groups.entry(body).or_default();
            if let Some((_, sites)) = variants.iter_mut().find(|(p, _)| p.as_ref() == policy) {
                sites.push(site);
            } else {
                variants.push((policy.cloned(), vec![site]));
            }
        }
        Ok(())
    };
    collect(primary)?;
    for source in others {
        collect(&compile(source, table, true)?)?;
    }
    Ok(groups
        .into_values()
        .flatten()
        .filter_map(|(_, sites)| (sites.len() > 1).then_some(sites))
        .collect())
}
