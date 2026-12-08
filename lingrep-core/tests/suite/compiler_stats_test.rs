// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic)]
//! `CompilerStats` reported for whole catalogs and builder registrations.
//!
//! `generated_owned_bytes` is left out: it charges `size_of` values, which
//! change with the features a build enables.

use lingrep_core::fsm::{CompileLimits, CompilerStats, FsmBuilder, PatternSource, compile_catalog};
use lingrep_core::testing::catalogs::tracked_catalog_sources;

fn render(stats: &CompilerStats) -> String {
    format!(
        "definitions={} lexicon-members={} expressions={} references={} depth={} regex-bytes={} \
         metadata-bytes={} expansion-work={} nfa-states={} transitions={} source-bytes={}",
        stats.definitions(),
        stats.lexicon_members(),
        stats.expression_nodes(),
        stats.reference_edges(),
        stats.max_depth(),
        stats.regex_bytes(),
        stats.metadata_bytes(),
        stats.expansion_work(),
        stats.nfa_states(),
        stats.transitions(),
        stats.source_bytes(),
    )
}

fn catalog_stats(name: &str, text: &str) -> String {
    let stats = compile_catalog(PatternSource::named(name, text), CompileLimits::default())
        .unwrap_or_else(|error| panic!("{name} must compile: {error}"))
        .stats;
    render(&stats)
}

fn document_stats(name: &str, text: &str) -> String {
    let mut builder = FsmBuilder::new();
    builder
        .add_document(PatternSource::named(name, text))
        .unwrap_or_else(|error| panic!("{name} must register: {error}"));
    let stats = builder
        .build()
        .unwrap_or_else(|error| panic!("{name} must build: {error}"))
        .stats;
    render(&stats)
}

#[test]
fn tracked_catalog_compiler_stats_are_pinned() {
    let report = tracked_catalog_sources()
        .into_iter()
        .map(|(name, text)| {
            format!(
                "{name}\n  catalog  {}\n  document {}",
                catalog_stats(&name, &text),
                document_stats(&name, &text)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    insta::with_settings!({description => lingrep_core::testing::catalogs::CATALOG_PIN_HINT}, {
        insta::assert_snapshot!(report);
    });
}

#[test]
fn construct_compiler_stats_are_pinned() {
    let cases = [
        (
            "enhanced binding endpoint regex",
            "pattern p := (?<v> [upos=VERB]) where $v -[enhanced obj]-> (?<a> [lemma~/abc/]).",
        ),
        (
            "enhanced reference endpoints",
            "pattern p := (?<v> [upos=VERB]) (?<a> [lemma~/abc/]) where $v -[enhanced obj]-> $a.",
        ),
        (
            "skip",
            "test dropped := text ~ /\\A\\W\\z/.\n\n\
             skip: @dropped\n\
             pattern p := [text=for] [text=example].",
        ),
        (
            "test referenced twice",
            "test t := lemma ~ /ab/.\npattern p := [@t] [@t].",
        ),
    ];
    let report = cases
        .iter()
        .map(|(case, text)| {
            format!(
                "{case}\n  catalog  {}\n  document {}",
                catalog_stats("t.lx", text),
                document_stats("t.lx", text)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!(report);
}

#[test]
fn a_registered_definition_reports_its_compiler_stats() {
    let mut builder = FsmBuilder::new();
    builder
        .add_definition(PatternSource::named(
            "a.lx",
            "a := (?<x> [lemma~/ab/]) [upos=NOUN]+.",
        ))
        .expect("definition registers");
    builder
        .add_definition(PatternSource::named("b.lx", "b := a [text=x]."))
        .expect("definition registers");
    let stats = builder.build().expect("catalog builds").stats;
    insta::assert_snapshot!(render(&stats));
}
