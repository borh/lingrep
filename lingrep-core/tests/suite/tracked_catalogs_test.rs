//! Compilation, formatting, expansion, and campaign-metadata checks across every tracked catalog.

use lingrep_core::fsm::{
    CompileLimits, ExpandedDefinitionKind, PatternSource, compile_catalog,
    expand_pattern_definition, format_pattern_source, render_pattern_error,
};
use std::collections::{BTreeMap, BTreeSet};

use lingrep_core::testing::catalogs::{
    CATALOG_PIN_HINT, GuardrailRole, RuntimeRegime, catalog_campaign_descriptors, repository_root,
    tracked_catalog_sources, tracked_catalogs,
};

#[test]
fn every_tracked_catalog_compiles() {
    let root = repository_root();
    let catalogs = tracked_catalogs();

    assert!(
        catalogs.len() >= 4,
        "expected the shipped catalogs to be discovered, found {catalogs:?}"
    );

    let mut failures = Vec::new();
    for catalog in &catalogs {
        let relative = catalog.strip_prefix(&root).unwrap_or(catalog);
        let name = relative.to_string_lossy().into_owned();
        let source = std::fs::read_to_string(catalog)
            .unwrap_or_else(|error| panic!("{name} must be readable: {error}"));

        if let Err(error) = compile_catalog(
            PatternSource::named(&name, &source),
            CompileLimits::default(),
        ) {
            failures.push(render_pattern_error(Some(&source), &error));
        }
    }

    assert!(
        failures.is_empty(),
        "tracked catalogs must compile:\n\n{}",
        failures.join("\n")
    );
}

#[test]
fn formatting_a_tracked_catalog_preserves_its_line_structure() {
    fn lines_with_collapsed_blanks(source: &str) -> Vec<&str> {
        let mut previous_blank = false;
        source
            .lines()
            .filter(|line| {
                let blank = line.trim().is_empty();
                let keep = !blank || !previous_blank;
                previous_blank = blank;
                keep
            })
            .collect()
    }

    let sources = tracked_catalog_sources();
    assert!(
        sources.len() >= 4,
        "expected the shipped catalogs to be discovered"
    );

    for (name, source) in sources {
        let formatted = format_pattern_source(
            PatternSource::named(&name, &source),
            CompileLimits::default(),
        )
        .unwrap_or_else(|error| panic!("{name} must format: {error}"))
        .source;

        let before = lines_with_collapsed_blanks(&source);
        let after: Vec<&str> = formatted.lines().collect();
        assert_eq!(
            before.len(),
            after.len(),
            "{name}: formatting changed the line count"
        );

        for (index, (original, emitted)) in before.iter().zip(&after).enumerate() {
            let line = index + 1;
            assert_eq!(
                original.trim().is_empty(),
                emitted.trim().is_empty(),
                "{name}:{line}: a blank line appeared or vanished"
            );
            if original.trim().is_empty() {
                continue;
            }
            let indent = |text: &str| text.len() - text.trim_start().len();
            assert_eq!(
                indent(original),
                indent(emitted),
                "{name}:{line}: indentation moved\n  - {original}\n  + {emitted}"
            );
        }

        let again = format_pattern_source(
            PatternSource::named(&name, &formatted),
            CompileLimits::default(),
        )
        .unwrap_or_else(|error| panic!("{name} must re-format: {error}"))
        .source;
        assert_eq!(again, formatted, "{name}: formatting is not idempotent");
    }
}

#[test]
fn every_tracked_definition_expands_to_compilable_pattern() {
    let mut expanded_definitions = 0;
    let mut with_references = 0;

    for (name, source) in tracked_catalog_sources() {
        let compiled = compile_catalog(
            PatternSource::named(&name, &source),
            CompileLimits::default(),
        )
        .unwrap_or_else(|error| {
            panic!(
                "{name} must compile: {}",
                render_pattern_error(None, &error)
            )
        });

        for definition in compiled.matcher.patterns().keys() {
            let expansion = expand_pattern_definition(
                PatternSource::named(&name, &source),
                CompileLimits::default(),
                definition,
            )
            .unwrap_or_else(|error| panic!("{name}: expanding {definition}: {error}"));

            let Some(expansion) = expansion else {
                continue;
            };
            expanded_definitions += 1;
            assert_eq!(expansion.kind, ExpandedDefinitionKind::Pattern);

            let Some(text) = expansion.expanded else {
                assert!(
                    expansion.references.is_empty(),
                    "{name}: {definition} recorded references without an expansion"
                );
                continue;
            };
            with_references += 1;
            assert!(
                !expansion.references.is_empty(),
                "{name}: {definition} expanded without recording what it substituted"
            );
            compile_catalog(
                PatternSource::named("expansion.lx", &text),
                CompileLimits::default(),
            )
            .unwrap_or_else(|error| {
                panic!(
                    "{name}: the expansion of {definition} does not compile: {}\n{text}",
                    render_pattern_error(None, &error)
                )
            });
        }
    }

    assert!(
        expanded_definitions > 100,
        "expected the tracked catalogs' patterns to be expanded, saw {expanded_definitions}"
    );
    assert!(
        with_references > 50,
        "expected most tracked patterns to stand on a fragment, saw {with_references}"
    );
}

#[test]
fn tracked_pattern_execution_attributes_are_pinned() {
    let observed = tracked_catalog_sources()
        .into_iter()
        .filter(|(name, _)| name.starts_with("patterns/"))
        .map(|(name, source)| {
            let matcher = compile_catalog(
                PatternSource::named(&name, &source),
                CompileLimits::default(),
            )
            .unwrap_or_else(|error| panic!("{name} must compile: {error:?}"))
            .matcher;
            let attributes = matcher
                .execution_attributes()
                .iter()
                .map(|key| key.as_str().to_owned())
                .collect::<Vec<_>>()
                .join(", ");
            format!("{name}: {attributes}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    insta::with_settings!({description => CATALOG_PIN_HINT}, {
        insta::assert_snapshot!(observed);
    });
}

#[test]
fn every_pattern_catalog_has_a_pinned_guardrail_role() {
    let descriptors = catalog_campaign_descriptors();

    let discovered: Vec<String> = tracked_catalog_sources()
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name.starts_with("patterns/"))
        .collect();

    let pinned: Vec<String> = descriptors
        .iter()
        .map(|descriptor| descriptor.path.to_owned())
        .collect();
    assert_eq!(
        discovered, pinned,
        "every catalog under patterns/ must be registered in catalog_campaign_descriptors"
    );

    assert!(
        descriptors
            .iter()
            .any(|descriptor| descriptor.role == GuardrailRole::Substantive),
        "the suite must contain substantive catalogs"
    );
    assert!(
        descriptors
            .iter()
            .all(|descriptor| !descriptor.regimes.is_empty()),
        "every registered catalog must declare at least one regime"
    );
    assert!(
        descriptors
            .iter()
            .all(|descriptor| !descriptor.description.trim().is_empty()),
        "every registered catalog must have a non-empty description"
    );

    let root = repository_root();
    for descriptor in &descriptors {
        let source = std::fs::read_to_string(root.join(descriptor.path))
            .unwrap_or_else(|error| panic!("{} must be readable: {error}", descriptor.path));

        let uses_lookaround = ["preceded_by(", "followed_by("]
            .iter()
            .any(|construct| source.contains(construct));
        assert_eq!(
            descriptor.regimes.contains(&RuntimeRegime::Lookaround),
            uses_lookaround,
            "{}: the Lookaround tag does not match the catalog's lookaround constructs",
            descriptor.path
        );

        assert_eq!(
            descriptor.regimes.contains(&RuntimeRegime::SameAs),
            source.contains("same_as("),
            "{}: the SameAs tag does not match the catalog's `same_as` use",
            descriptor.path
        );

        assert_eq!(
            descriptor.regimes.contains(&RuntimeRegime::SpanPaths),
            source.contains("span("),
            "{}: the SpanPaths tag must cover every span constraint",
            descriptor.path
        );
        assert_eq!(
            descriptor.regimes.contains(&RuntimeRegime::Relations),
            source.contains("]->"),
            "{}: the Relations tag does not match the catalog's `where` arrows",
            descriptor.path
        );

        assert_eq!(
            descriptor
                .regimes
                .contains(&RuntimeRegime::EnhancedRelations),
            source.contains("-[enhanced "),
            "{}: the EnhancedRelations tag does not match the catalog's enhanced edge constraints",
            descriptor.path
        );

        assert_eq!(
            descriptor.regimes.contains(&RuntimeRegime::PolicyProgram),
            source.lines().any(|line| line.trim_end() == "policy"),
            "{}: the PolicyProgram tag does not match the catalog's policy block",
            descriptor.path
        );

        assert_eq!(
            descriptor.regimes.contains(&RuntimeRegime::RecordTransform),
            source
                .lines()
                .any(|line| line.trim_start().starts_with("transform:")),
            "{}: the RecordTransform tag does not match the catalog's transform list",
            descriptor.path
        );

        let bytes = source.as_bytes();
        let uses_bounded_repeat = bytes.iter().enumerate().any(|(index, byte)| {
            *byte == b'{' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)
        });
        assert_eq!(
            descriptor.regimes.contains(&RuntimeRegime::BoundedRepeat),
            uses_bounded_repeat,
            "{}: the BoundedRepeat tag does not match the catalog's `{{n,m}}` use",
            descriptor.path
        );
    }
}

#[test]
fn a_regime_scoped_campaign_selects_exactly_the_catalogs_that_exercise_it() {
    let descriptors = catalog_campaign_descriptors();

    let selected = |regimes: &[RuntimeRegime]| -> Vec<&str> {
        descriptors
            .iter()
            .filter(|descriptor| descriptor.affected_by(regimes))
            .map(|descriptor| descriptor.path)
            .collect()
    };

    let regimes: BTreeSet<RuntimeRegime> = descriptors
        .iter()
        .flat_map(|descriptor| descriptor.regimes.iter().copied())
        .collect();
    let selections = regimes
        .iter()
        .map(|regime| format!("{regime:?}: {}", selected(&[*regime]).join(", ")))
        .collect::<Vec<_>>()
        .join("\n");
    insta::with_settings!({description => CATALOG_PIN_HINT}, {
        insta::assert_snapshot!(selections);
    });

    let union: BTreeSet<&str> = selected(&[RuntimeRegime::Lookaround])
        .into_iter()
        .chain(selected(&[RuntimeRegime::Capture]))
        .collect();
    assert_eq!(
        selected(&[RuntimeRegime::Lookaround, RuntimeRegime::Capture]),
        union.into_iter().collect::<Vec<_>>()
    );

    assert!(selected(&[]).is_empty());
}

#[test]
fn sentence_final_identical_bodies_have_reviewed_categories() {
    let source =
        std::fs::read_to_string(repository_root().join("patterns/discourse/sentence-final.lx"))
            .expect("sentence-final catalog");
    let input = PatternSource::named("patterns/discourse/sentence-final.lx", &source);
    let compiled = compile_catalog(input, CompileLimits::default()).expect("valid catalog");
    let mut bodies: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (name, pattern) in compiled.matcher.patterns() {
        let definition = expand_pattern_definition(input, CompileLimits::default(), name)
            .expect("valid definition")
            .expect("emitting definition");
        let formatted = format_pattern_source(
            PatternSource::named("definition.lx", &definition.declaration),
            CompileLimits::default(),
        )
        .expect("formatted definition");
        let body = formatted
            .source
            .split_once(":=")
            .expect("definition body")
            .1
            .trim()
            .to_owned();
        bodies.entry(body).or_default().push((
            name.to_string(),
            pattern.metadata["category"]
                .as_str()
                .expect("category")
                .to_owned(),
        ));
    }
    let mut duplicates: Vec<_> = bodies
        .into_values()
        .filter(|names| names.len() > 1)
        .collect();
    for names in &mut duplicates {
        names.sort();
    }
    duplicates.sort();
    let mut reviewed: Vec<Vec<(String, String)>> = vec![
        vec![
            ("と考えられる".into(), "S2C 推量判断の提示".into()),
            (
                "と考えられる_S1F".into(),
                "S1F 判断の言い換え・再提示".into(),
            ),
        ],
        vec![
            ("と言える".into(), "S2D 書き手による判断明示".into()),
            ("と言える_S1F".into(), "S1F 判断の言い換え・再提示".into()),
        ],
        vec![
            ("のである_S2F".into(), "S2H 強調".into()),
            ("のである_S1E".into(), "S1E 説明・提示".into()),
        ],
    ];
    for names in &mut reviewed {
        names.sort();
    }
    reviewed.sort();
    assert_eq!(
        duplicates, reviewed,
        "review new identical bodies and their categories"
    );
}
