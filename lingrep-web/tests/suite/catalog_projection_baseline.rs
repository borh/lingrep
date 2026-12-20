//! Snapshot baseline for how tracked catalogs project into the pattern browser's
//! default grouping field and candidate grouping fields.

use lingrep_core::testing::catalogs::{CATALOG_PIN_HINT, tracked_catalog_sources};
use lingrep_web::pattern_catalog::{pattern_metadata_pairs, project_pattern_catalog};
use lingrep_web::patterns::compile_web_pattern;
use lingrep_web::snapshot::{PatternDescriptor, PatternKey, PatternOrigin};

type Projection = (Option<String>, Vec<(String, usize)>);

fn projection_for(source: &str) -> Projection {
    let output = compile_web_pattern(source).expect("a tracked catalog must compile");
    let descriptors = pattern_metadata_pairs(&output.matcher)
        .into_iter()
        .enumerate()
        .map(|(index, (name, metadata))| PatternDescriptor {
            key: PatternKey::new(index).expect("catalog fits the pattern key space"),
            name,
            exact_total: 0,
            metadata_conflicts: Box::default(),
            metadata,
            origin: PatternOrigin::Authored { chained_total: 0 },
        })
        .collect::<Vec<_>>();

    let projection = project_pattern_catalog(&descriptors);
    (
        projection.default_grouping_field,
        projection
            .grouping_fields
            .into_iter()
            .map(|field| (field.key, field.populated))
            .collect(),
    )
}

#[test]
fn every_tracked_catalog_projects_to_its_pinned_grouping() {
    let projections = tracked_catalog_sources()
        .into_iter()
        .map(|(name, source)| format!("{name}: {:?}", projection_for(&source)))
        .collect::<Vec<_>>()
        .join("\n");
    insta::with_settings!({description => CATALOG_PIN_HINT}, {
        insta::assert_snapshot!(projections);
    });
}

#[test]
fn dropping_metadata_clears_projected_grouping() {
    let with_category = "category: \"a\"\np := [unidic.pos1=代名詞].\n\
                         category: \"a\"\nq := [unidic.pos1=動詞].\n";
    let without = "p := [unidic.pos1=代名詞].\nq := [unidic.pos1=動詞].\n";

    assert_eq!(
        projection_for(with_category),
        (
            Some("category".to_owned()),
            vec![("category".to_owned(), 2)]
        )
    );
    assert_eq!(projection_for(without), (None, vec![]));
}
