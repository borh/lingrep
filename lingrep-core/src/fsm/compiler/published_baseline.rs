//! Snapshot of published records over catalog `examples:` and committed [`campaign_sentences`](crate::testing::campaign_sentences) fixtures.
//!
//! Coverage is scoped to those two input sets and records both published and authored names along with every capture span.

#![cfg(test)]

use std::collections::BTreeMap;

use super::compile_catalog;
use super::limits::CompileLimits;
use crate::fsm::PatternSource;
use crate::fsm::policy::{PolicyStats, apply_policy_records};
use crate::fsm::policy_engine::ProgramStats;
use crate::testing::campaign_sentences::baseline_sentences;
use crate::testing::catalogs::tracked_catalog_sources;

#[test]
fn repository_catalog_published_records() {
    let baseline = tracked_catalog_sources()
        .into_iter()
        .map(|(name, text)| {
            let output =
                compile_catalog(PatternSource::named(&name, &text), CompileLimits::default())
                    .unwrap_or_else(|error| panic!("{name} must compile: {error}"));

            let mut per_sentence = BTreeMap::new();

            let sentences = baseline_sentences(&output.matcher);

            {
                for (label, tokens) in sentences {
                    let matches = output.matcher.find_matches(&tokens);
                    let anchors = output.matcher.anchor_positions(&tokens);
                    let mut stats = PolicyStats::default();
                    let mut program =
                        ProgramStats::for_program(output.matcher.catalog_policy().program());
                    let records = apply_policy_records(
                        output.matcher.catalog_policy(),
                        &matches,
                        &tokens,
                        &anchors,
                        &mut stats,
                        &mut program,
                        None,
                    )
                    .unwrap_or_else(|error| panic!("{name}/{label}: {error}"));

                    per_sentence.insert(
                        label,
                        records
                            .iter()
                            .map(|record| {
                                let captures = record
                                    .components
                                    .iter()
                                    .map(|capture| {
                                        format!(
                                            "{}<{}>{}..{}",
                                            capture.name, capture.path, capture.start, capture.end
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join(" ");
                                format!(
                                    "{} ({}) {}..{} raw {}..{} captures=[{captures}]",
                                    record.name,
                                    record.raw.pattern,
                                    record.start,
                                    record.end,
                                    record.raw.start,
                                    record.raw.end,
                                )
                            })
                            .collect::<Vec<_>>(),
                    );
                }
            }
            (name, per_sentence)
        })
        .collect::<BTreeMap<_, _>>();

    insta::with_settings!({description => crate::testing::catalogs::CATALOG_PIN_HINT}, {
        insta::assert_debug_snapshot!(baseline);
    });
}
