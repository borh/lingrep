//! Baseline for how repository catalogs project into the pattern browser.
//!
//! Metadata is not load-bearing for matching, so a migration can preserve every
//! match and still break the UI. `project_pattern_catalog` picks the browser's
//! grouping field out of metadata by a cardinality heuristic; nothing about
//! matching would notice if that pick changed.
//!
//! The lingrep patterns improvement spec requires the migration to preserve the selected
//! `default_grouping_field` and the grouping candidate set. It could not: the
//! only existing test of the projection feeds it synthetic descriptors, so
//! nothing recorded what the real catalogs produce. This is that record, and it
//! has to exist before the migration rather than after — afterwards there is
//! nothing left to compare against.
//!
//! Built directly from `pattern_metadata_pairs`, the function the server
//! itself calls, rather than a re-implementation of the conversion. A baseline
//! that pinned a copy would stay green while the real path broke.

use lingrep_core::testing::catalogs::{CATALOG_PIN_HINT, tracked_catalog_sources};
use lingrep_web::pattern_catalog::{pattern_metadata_pairs, project_pattern_catalog};
use lingrep_web::patterns::compile_web_pattern;
use lingrep_web::snapshot::{PatternDescriptor, PatternKey, PatternOrigin};

/// One catalog's metadata-derived projection, as `(default field, candidate
/// fields with their populated counts)`.
type Projection = (Option<String>, Vec<(String, usize)>);

fn projection_for(source: &str) -> Projection {
    let output = compile_web_pattern(source).expect("a tracked catalog must compile");
    // Mirrors `SnapshotSink::new`: descriptors are seeded in catalog order with
    // no match counts yet. `exact_total` is runtime data, not a property of the
    // catalog, and it feeds only the result ordering and `auto_load` -- never
    // the grouping fields this pins. Leaving it zero keeps the baseline a
    // statement about the catalog alone.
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

/// The projection of every tracked catalog.
///
/// The heuristic admits a key only when at least two definitions carry it and
/// its distinct values number at most half that count, so a key that is unique
/// per definition is never a grouping candidate. Order is `category,
/// subcategory, family, type`, then everything else by descending count and
/// then by key.
///
/// Counts are over emitting patterns, since `patterns()` is what the browser
/// receives, and definitions that share a published name count once. The
/// count therefore differs from the number of `metadata` blocks in the file.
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
fn the_baseline_would_notice_a_dropped_key() {
    // Guards the guard. The assertion above is only worth its line count if
    // removing metadata actually moves the projection -- otherwise a migration
    // could drop every key and the baseline would still pass.
    let with_category = "category: \"a\"\np := [unidic.pos1=代名詞].\n\
                         category: \"a\"\nq := [unidic.pos1=動詞].\n";
    // Same definitions with no metadata.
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
