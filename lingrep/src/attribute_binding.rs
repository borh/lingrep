//! Formats schema-binding errors and compatibility warnings (`attribute_unavailable`,
//! `text_unfolded`, `division_unavailable`, `span_kind_unavailable`, `attribute_unobserved`,
//! `relation_label_unobserved`, `label_outside_declared_set`)
//! for the CLI.

use lingrep_core::fsm::{
    BoundCatalog, CatalogAnalysis, CompileOutput, DiagnosticCode, SchemaBindError,
};
use lingrep_core::token_match::{AttributeKey, TokenSchema};

use crate::cli::ExecutionCliConfig;
use crate::error::CliError;
use crate::protocol::diagnostic::DiagnosticStage;

/// How many referencing definitions one notice names before eliding.
const NAMED_REFERRERS: usize = 3;

/// Wraps a bind error as [`CliError::CatalogBinding`] (when a source location is present) or
/// [`CliError::InvalidArgs`].
///
/// `schema` is the display name of the token schema (typically from [`analyzer_name`]).
pub(crate) fn bind_refusal(error: &SchemaBindError, schema: &str) -> CliError {
    let message =
        format!("the catalog cannot bind to this corpus's token schema ({schema}): {error}");
    if let Some(location) = binding_location(error) {
        CliError::CatalogBinding {
            message: format!(
                "{}:{}:{}: {message}",
                location.source_name.as_deref().unwrap_or_default(),
                location.line.unwrap_or_default(),
                location.column.unwrap_or_default(),
            ),
            location: Box::new(location),
        }
    } else {
        CliError::InvalidArgs(message)
    }
}

pub(crate) fn binding_location(
    error: &SchemaBindError,
) -> Option<crate::protocol::diagnostic::DiagnosticLocation> {
    use crate::protocol::diagnostic::DiagnosticLocation;
    use crate::protocol::query::SourceSpan;

    let location = error.location()?;
    let range = location.byte_range();
    Some(DiagnosticLocation {
        source_name: Some(location.source_name().to_owned()),
        source_span: Some(SourceSpan {
            start: range.start as u64,
            end: range.end as u64,
        }),
        line: Some(location.line() as u64),
        column: Some(location.column() as u64),
        corpus_sentence_ordinal: None,
        token_index: None,
    })
}

/// One `attribute_unavailable` message per unavailable attribute, in the
/// bound catalog's sorted order.
pub(crate) fn unavailable_attribute_messages(
    unavailable: &[AttributeKey],
    analysis: &CatalogAnalysis,
    schema: &str,
) -> Vec<String> {
    unavailable
        .iter()
        .map(|attribute| {
            let referrers: Vec<String> = analysis
                .references_to(attribute)
                .map(|site| {
                    format!(
                        "`{}` ({}:{})",
                        site.definition, site.source_name, site.declaration_line
                    )
                })
                .collect();
            let definition_reference = !referrers.is_empty();
            let referenced_by = if referrers.is_empty() {
                "the catalog configuration".to_owned()
            } else if referrers.len() > NAMED_REFERRERS {
                format!(
                    "{}, and {} more",
                    referrers[..NAMED_REFERRERS].join(", "),
                    referrers.len() - NAMED_REFERRERS
                )
            } else {
                referrers.join(", ")
            };
            let consequence = if definition_reference {
                "; positive tests over it match nothing, and only `!(…)` complements hold"
            } else {
                ""
            };
            format!(
                "`{attribute}` is referenced by {referenced_by} but this corpus's token schema \
                 ({schema}) does not carry it{consequence}"
            )
        })
        .collect()
}

/// Writes `attribute_unavailable` warnings to stderr regardless of `--progress`.
pub(crate) fn write_unavailable_attribute_notices(
    bound: &BoundCatalog,
    analysis: &CatalogAnalysis,
    schema: &str,
    config: &ExecutionCliConfig,
) -> Result<(), CliError> {
    for message in unavailable_attribute_messages(bound.unavailable_attributes(), analysis, schema)
    {
        config.warn(
            DiagnosticStage::Catalog,
            "attribute_unavailable",
            message,
            None,
        )?;
    }
    Ok(())
}

/// Writes compiler normalization warnings (`literal_normalized`, `regex_not_nfc`,
/// `literal_folded`, `regex_not_folded`) to stderr regardless of `--progress`.
pub(crate) fn write_normalization_notices(
    compiled: &CompileOutput,
    config: &ExecutionCliConfig,
) -> Result<(), CliError> {
    for diagnostic in &compiled.diagnostics {
        let code = match diagnostic.code() {
            DiagnosticCode::NormalizedLiteral => "literal_normalized",
            DiagnosticCode::RegexNotNfc => "regex_not_nfc",
            DiagnosticCode::FoldedLiteral => "literal_folded",
            DiagnosticCode::RegexNotFolded => "regex_not_folded",
            _ => continue,
        };
        let location = diagnostic.location();
        config.warn(
            DiagnosticStage::Catalog,
            code,
            format!(
                "{}:{}:{}: {}",
                location.source_name(),
                location.line(),
                location.column(),
                diagnostic.message
            ),
            None,
        )?;
    }
    Ok(())
}

/// Returns a `text_unfolded` warning when the catalog references `text` and `schema` stores `text`
/// unfolded (without `surface`).
pub(crate) fn unfolded_text_message(
    schema: &TokenSchema,
    analysis: &CatalogAnalysis,
    schema_name: &str,
) -> Option<String> {
    let text = AttributeKey::new("text").expect("text is canonical");
    if schema.text_is_folded_key() || !schema.keys().contains(&text) {
        return None;
    }
    let referrers: Vec<String> = analysis
        .references_to(&text)
        .map(|site| format!("`{}`", site.definition))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if referrers.is_empty() {
        return None;
    }
    let referenced_by = if referrers.len() > NAMED_REFERRERS {
        format!(
            "{}, and {} more",
            referrers[..NAMED_REFERRERS].join(", "),
            referrers.len() - NAMED_REFERRERS
        )
    } else {
        referrers.join(", ")
    };
    let verb = if referrers.len() == 1 {
        "compares"
    } else {
        "compare"
    };
    Some(format!(
        "{referenced_by} {verb} `text` as the folded match key, but this corpus's token \
         schema ({schema_name}) carries `text` unfolded, so a token spelled ＮＨＫ or ｶﾞﾗｽ \
         matches neither `[text=ＮＨＫ]` nor `[text=NHK]`. This corpus was prepared before \
         0.9: rebuild it with this ling (`ling corpus build`)"
    ))
}

/// Writes [`unfolded_text_message`] to stderr regardless of `--progress`.
pub(crate) fn write_unfolded_text_notice(
    schema: &TokenSchema,
    analysis: &CatalogAnalysis,
    schema_name: &str,
    config: &ExecutionCliConfig,
) -> Result<(), CliError> {
    let Some(message) = unfolded_text_message(schema, analysis, schema_name) else {
        return Ok(());
    };
    config.warn(DiagnosticStage::Catalog, "text_unfolded", message, None)
}

pub(crate) fn write_unobserved_division_notices(
    kinds: &[compact_str::CompactString],
    observes: impl Fn(&str) -> bool,
    config: &ExecutionCliConfig,
    run_id: Option<&str>,
) -> Result<(), CliError> {
    for kind in kinds.iter().filter(|kind| !observes(kind)) {
        config.warn(
            DiagnosticStage::Catalog,
            "division_unavailable",
            format!(
                "`within={kind}` lookarounds match within their own sentence: this corpus \
                 observes no `{kind}` divisions"
            ),
            run_id,
        )?;
    }
    Ok(())
}

/// Writes a `span_kind_unavailable` warning for each catalog span constraint and `--by-span` kind
/// absent from `report.span_kinds_observed`; emits nothing when no sentences were admitted.
pub(crate) fn write_unobserved_span_kind_notices(
    catalog: &lingrep_core::fsm::CompiledCatalog,
    report: &lingrep_core::execution::ExecutionReport,
    by_span: Option<(&str, bool)>,
    config: &ExecutionCliConfig,
    run_id: &str,
) -> Result<(), CliError> {
    if report.counts.sentences_admitted == 0 {
        return Ok(());
    }
    let constrained = catalog
        .span_constraint_kinds()
        .iter()
        .zip(&report.span_kinds_observed)
        .filter(|(_, observed)| !**observed)
        .map(|((kind, definitions), _)| {
            let named = named_referrers(definitions);
            format!(
                "no sentence of this run carries a `{kind}` span, so nothing matches the span \
                 constraints of {named}"
            )
        });
    let grouped = by_span.filter(|(_, observed)| !observed).map(|(kind, _)| {
        format!(
            "`--by-span {kind}`: no sentence of this run carries a `{kind}` span, so every \
                 record is unkeyed"
        )
    });
    for message in constrained.chain(grouped) {
        config.warn(
            DiagnosticStage::Matching,
            "span_kind_unavailable",
            message,
            Some(run_id),
        )?;
    }
    Ok(())
}

/// Formats an artifact's recorded analyzer family and extraction profile as a schema label
/// (for example, `"vibrato morphology"`).
pub(crate) fn analyzer_name(record: &lingrep_corpus::AnalyzerRecord) -> String {
    format!("{} {}", record.family, record.profile)
}

const MAX_NAMED_OUT_OF_SET_VALUES: usize = 8;

/// One `label_outside_declared_set` message per declaration for which the
/// corpus has values outside the set, naming the most frequent values with
/// token counts.
pub(crate) fn out_of_set_label_messages(
    declarations: &[lingrep_core::fsm::LabelDeclaration],
    observed: &[lingrep_core::fsm::OutOfSetValues],
) -> Vec<String> {
    declarations
        .iter()
        .zip(observed)
        .filter(|(_, values)| !values.is_empty())
        .map(|(declaration, values)| {
            let mut counted: Vec<(&str, u64)> = values
                .values
                .iter()
                .map(|(value, count)| (value.as_str(), *count))
                .collect();
            counted.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(right.0)));
            let mut named: Vec<String> = counted
                .iter()
                .take(MAX_NAMED_OUT_OF_SET_VALUES)
                .map(|(value, count)| format!("`{value}` ({count})"))
                .collect();
            let elided_tokens = counted
                .iter()
                .skip(MAX_NAMED_OUT_OF_SET_VALUES)
                .map(|(_, count)| count)
                .sum::<u64>()
                + values.untracked_tokens;
            if elided_tokens > 0 {
                named.push(format!("{elided_tokens} tokens with other values"));
            }
            format!(
                "the corpus has `{}` values outside the label set `{}` declared at {}:{}: {}; \
                 the catalog's literals may not match this corpus's annotation scheme",
                declaration.attribute().as_str(),
                declaration.set_name(),
                declaration.source_name(),
                declaration.line(),
                named.join(", ")
            )
        })
        .collect()
}

pub(crate) fn write_out_of_set_label_notices(
    declarations: &[lingrep_core::fsm::LabelDeclaration],
    observed: &[lingrep_core::fsm::OutOfSetValues],
    config: &ExecutionCliConfig,
    run_id: &str,
) -> Result<(), CliError> {
    for message in out_of_set_label_messages(declarations, observed) {
        config.warn(
            DiagnosticStage::Matching,
            "label_outside_declared_set",
            message,
            Some(run_id),
        )?;
    }
    Ok(())
}

fn named_referrers(definitions: &[compact_str::CompactString]) -> String {
    let definitions: Vec<String> = definitions
        .iter()
        .map(|definition| format!("`{definition}`"))
        .collect();
    if definitions.len() > NAMED_REFERRERS {
        format!(
            "{}, and {} more",
            definitions[..NAMED_REFERRERS].join(", "),
            definitions.len() - NAMED_REFERRERS
        )
    } else {
        definitions.join(", ")
    }
}

/// Writes an `attribute_unobserved` warning for each on-demand CoNLL-U key without a value on
/// any scanned word, and a `relation_label_unobserved` warning for each relation label term
/// that matched no scanned edge; emits nothing when no sentences were admitted.
pub(crate) fn write_unobserved_value_notices(
    compiled: &CompileOutput,
    report: &lingrep_core::execution::ExecutionReport,
    config: &ExecutionCliConfig,
    run_id: &str,
) -> Result<(), CliError> {
    if report.counts.sentences_admitted == 0 {
        return Ok(());
    }
    for (key, observed) in &report.observations.annotation_keys {
        if *observed {
            continue;
        }
        let mut definitions = Vec::new();
        for site in compiled.analysis.references_to(key) {
            if !definitions.contains(&site.definition) {
                definitions.push(site.definition.clone());
            }
        }
        config.warn(
            DiagnosticStage::Matching,
            "attribute_unobserved",
            format!(
                "no scanned word has a value for `{}` (used by {}). Check the key spelling and search scope.",
                key.as_str(),
                named_referrers(&definitions)
            ),
            Some(run_id),
        )?;
    }
    for (term, _) in compiled
        .matcher
        .relation_label_references()
        .iter()
        .zip(&report.observations.relation_labels)
        .filter(|(term, observed)| {
            !**observed && (!term.is_enhanced() || report.observations.enhanced_edges)
        })
    {
        let layer = if term.is_enhanced() {
            "enhanced"
        } else {
            "basic"
        };
        config.warn(
            DiagnosticStage::Matching,
            "relation_label_unobserved",
            format!(
                "no {layer} edge in the scanned sentences matches `{}` (used by {}). Check the label and search scope.",
                term.authored(),
                named_referrers(term.definitions())
            ),
            Some(run_id),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};
    use lingrep_core::token_match::TokenSchema;

    fn compiled(source: &str) -> lingrep_core::fsm::CompileOutput {
        compile_catalog(
            PatternSource::named("t.lx", source),
            CompileLimits::default(),
        )
        .expect("catalog compiles")
    }

    #[test]
    fn unavailable_attribute_notice_includes_attribute_referrers_and_schema() {
        let output = compiled("p := [unidic.cform~連用形].\nq := [unidic.cform=終止形-一般].");
        let bound = output
            .matcher
            .bind(&TokenSchema::from_keys(["text"]).unwrap())
            .expect("binds with the attribute unavailable");

        let messages = unavailable_attribute_messages(
            bound.unavailable_attributes(),
            &output.analysis,
            "pretokenized syntax",
        );

        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0],
            "`unidic.cform` is referenced by `p` (t.lx:1), `q` (t.lx:2) but this corpus's \
             token schema (pretokenized syntax) does not carry it; positive tests over it match \
             nothing, and only `!(…)` complements hold"
        );
    }

    #[test]
    fn policy_only_attribute_reports_catalog_configuration_as_referrer() {
        let output = compiled("key: [unidic.pos1]\npattern p := [text=猫].");
        let bound = output
            .matcher
            .bind_with_projection(
                &TokenSchema::from_keys(["text"]).unwrap(),
                lingrep_core::execution::cached_run_attributes(&output.matcher),
            )
            .expect("binds with the projection attribute unavailable");

        let messages = unavailable_attribute_messages(
            bound.unavailable_attributes(),
            &output.analysis,
            "vibrato tokenize",
        );

        assert_eq!(messages.len(), 1);
        assert!(
            messages[0].starts_with("`unidic.pos1` is referenced by the catalog configuration"),
            "{}",
            messages[0]
        );
    }

    #[test]
    fn a_long_referrer_list_is_elided_after_three() {
        let output = compiled(
            "a := [feat.Case=Nom].\nb := [feat.Case=Acc].\nc := [feat.Case=Dat].\nd := [feat.Case=Gen].",
        );
        let bound = output
            .matcher
            .bind(&TokenSchema::from_keys(["text"]).unwrap())
            .expect("binds");

        let messages = unavailable_attribute_messages(
            bound.unavailable_attributes(),
            &output.analysis,
            "vibrato morphology",
        );

        assert!(
            messages[0].contains("`c` (t.lx:3), and 1 more"),
            "{}",
            messages[0]
        );
    }

    #[test]
    fn dependency_where_bind_error_reports_requirement_as_invalid_args() {
        let output =
            compiled("pattern p := (?<s> [text=猫]) (?<v> [text=走る]) where $v -[nsubj]-> $s.");
        let error = output
            .matcher
            .bind(&TokenSchema::unidic_morphology())
            .expect_err("dependency edges are missing");

        let wrapped = bind_refusal(&error, "vibrato morphology");

        assert_eq!(
            wrapped.to_string(),
            "Invalid arguments: the catalog cannot bind to this corpus's token schema (vibrato \
             morphology): dependency `where` clauses require dep.head, dep.rel, which the \
             token schema does not carry"
        );
    }

    #[test]
    fn only_a_schema_carrying_text_without_surface_is_named_unfolded() {
        let output = compiled("g := [text=ＮＨＫ].\nh := [lemma=猫].");
        let message = |keys: &[&str]| {
            unfolded_text_message(
                &TokenSchema::from_keys(keys.iter().copied()).unwrap(),
                &output.analysis,
                "vibrato morphology",
            )
        };
        assert_eq!(
            message(&["text", "lemma"]).as_deref(),
            Some(
                "`g` compares `text` as the folded match key, but this corpus's token schema \
                 (vibrato morphology) carries `text` unfolded, so a token spelled ＮＨＫ or ｶﾞﾗｽ \
                 matches neither `[text=ＮＨＫ]` nor `[text=NHK]`. This corpus was prepared \
                 before 0.9: rebuild it with this ling (`ling corpus build`)"
            )
        );
        assert_eq!(message(&["text", "surface", "lemma"]), None);
        assert_eq!(message(&["lemma"]), None);
    }
}
