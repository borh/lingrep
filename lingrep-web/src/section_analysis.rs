use askama::Template;
use std::collections::{BTreeSet, HashSet};

use crate::section_comparison::SectionComparison;
use crate::section_contrast::{ContrastSelection, SectionContrast};
use crate::section_correspondence::CorrespondencePlot;
use crate::section_dendrogram::{ClusterOptions, DistanceMetric, Profiles};
use crate::section_tally::{SectionAvailability, SectionSlot};
use crate::snapshot::CompletedSnapshot;
use crate::templates::{SectionAnalysis, SectionOption, SectionScopeControl, TrustedFragmentHtml};
use lingrep_core::fsm::metadata_projection::{
    MetadataProjection, MetadataRow, PatternMetadataError, PatternMetadataSelection,
};

pub(crate) const DEFAULT_SECTION_LABELS: [&str; 9] = [
    "background",
    "introduction",
    "methods",
    "data",
    "results",
    "discussion",
    "conclusion",
    "future_work",
    "literature_review",
];

const PATTERN_DENDROGRAM_ROW_LIMIT: usize = 256;
const NAMED_GROUPS: &str = "@groups";

fn default_labels(labels: &[String]) -> Vec<String> {
    let preferred = labels
        .iter()
        .filter(|label| {
            DEFAULT_SECTION_LABELS
                .iter()
                .any(|name| label.eq_ignore_ascii_case(name))
        })
        .cloned()
        .collect::<Vec<_>>();
    if preferred.is_empty() {
        labels.to_vec()
    } else {
        preferred
    }
}

fn is_preferred_label(label: &str) -> bool {
    DEFAULT_SECTION_LABELS
        .iter()
        .any(|name| label.eq_ignore_ascii_case(name))
}

fn available_options(
    sections: &SectionAvailability,
    selected_labels: &[String],
) -> Vec<SectionOption> {
    let SectionAvailability::Available(tally) = sections else {
        return Vec::new();
    };
    let mut options = tally
        .slots()
        .iter()
        .enumerate()
        .filter_map(|(slot, descriptor)| match descriptor {
            SectionSlot::Label(label) if tally.universe(slot) > 0 => Some(SectionOption {
                label: label.clone(),
                count_label: crate::templates::format_count(tally.universe(slot)),
                selected: false,
            }),
            SectionSlot::Label(_) | SectionSlot::None => None,
        })
        .collect::<Vec<_>>();
    options.sort_by(|left, right| left.label.cmp(&right.label));
    let selected = selected_labels
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    for option in &mut options {
        option.selected = selected.contains(option.label.as_str());
    }
    options
}

pub(crate) fn available_section_labels(sections: &SectionAvailability) -> Vec<String> {
    let SectionAvailability::Available(tally) = sections else {
        return Vec::new();
    };
    let mut labels = tally
        .slots()
        .iter()
        .enumerate()
        .filter_map(|(slot, descriptor)| match descriptor {
            SectionSlot::Label(label) if tally.universe(slot) > 0 => {
                Some((std::cmp::Reverse(tally.universe(slot)), label.clone()))
            }
            SectionSlot::Label(_) | SectionSlot::None => None,
        })
        .collect::<Vec<_>>();
    labels.sort();
    labels.into_iter().map(|(_, label)| label).collect()
}

fn selected_section_labels(labels: Vec<String>, selected_labels: Option<&[String]>) -> Vec<String> {
    if let Some(selected) = selected_labels {
        let selected = selected.iter().map(String::as_str).collect::<HashSet<_>>();
        labels
            .into_iter()
            .filter(|label| selected.contains(label.as_str()))
            .collect()
    } else {
        default_labels(&labels)
    }
}

pub(crate) fn imrad_section_labels(sections: &SectionAvailability) -> Vec<String> {
    let labels = available_section_labels(sections);
    labels
        .into_iter()
        .filter(|label| is_preferred_label(label))
        .collect()
}

#[cfg(test)]
pub(crate) fn render_scope_control(
    snapshot: &CompletedSnapshot,
    workbench_id: &str,
    selected_labels: Option<&[String]>,
    cluster: ClusterOptions,
    contrast: &ContrastSelection,
    oob: bool,
) -> Option<TrustedFragmentHtml> {
    render_metadata_scope_control(
        (snapshot, &snapshot.sections),
        workbench_id,
        selected_labels,
        cluster,
        contrast,
        oob,
        &lingrep_core::fsm::metadata_projection::PatternMetadataSelection::default(),
    )
}

fn render_metadata_scope_control(
    (snapshot, sections): (&CompletedSnapshot, &SectionAvailability),
    workbench_id: &str,
    selected_labels: Option<&[String]>,
    cluster: ClusterOptions,
    contrast: &ContrastSelection,
    oob: bool,
    metadata: &lingrep_core::fsm::metadata_projection::PatternMetadataSelection,
) -> Option<TrustedFragmentHtml> {
    let selected = selected_section_labels(available_section_labels(sections), selected_labels);
    let options = available_options(sections, &selected);
    if options.is_empty() {
        return None;
    }
    let selected = options
        .iter()
        .filter(|option| option.selected)
        .map(|option| option.label.as_str())
        .collect::<Vec<_>>();
    let summary = match selected.as_slice() {
        [] => "None selected".to_owned(),
        [one] => (*one).to_owned(),
        [first, second] => format!("{first}, {second}"),
        [first, second, rest @ ..] => format!("{first}, {second} +{}", rest.len()),
    };
    let entries = crate::section_comparison::metadata_patterns(&snapshot.patterns);
    let fields = entries
        .iter()
        .flat_map(|pattern| pattern.strings.keys().cloned())
        .collect::<std::collections::BTreeSet<_>>();
    let values = entries
        .iter()
        .flat_map(|pattern| {
            pattern
                .strings
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
        })
        .collect::<std::collections::BTreeSet<_>>();
    let filter = metadata
        .filter
        .as_ref()
        .map_or_default(|(key, value)| format!("{key}={value}"));
    let filters = values
        .into_iter()
        .map(|(key, value)| {
            let value = format!("{key}={value}");
            crate::templates::PatternMetadataOption {
                selected: filter == value,
                label: value.clone(),
                value,
            }
        })
        .collect::<Vec<_>>();
    let groups = fields
        .into_iter()
        .map(|value| crate::templates::PatternMetadataOption {
            selected: metadata.group_by.as_ref() == Some(&value),
            label: value.clone(),
            value,
        })
        .collect::<Vec<_>>();
    SectionScopeControl {
        has_named_groups: !snapshot.named_groups.is_empty(),
        named_groups_selected: metadata.group_by.as_deref() == Some(NAMED_GROUPS),
        metadata_filters: filters,
        metadata_groups: groups,
        workbench_id,
        revision: snapshot.revision.0,
        options: &options,
        selected_count: selected.len(),
        total_count: options.len(),
        summary,
        summary_empty: selected.is_empty(),
        distance_value: cluster.distance.form_value(),
        cluster_minimum: cluster.minimum_occurrences,
        density: cluster.density,
        contrast,
        oob,
    }
    .render()
    .ok()
    .map(TrustedFragmentHtml::from_rendered)
}

pub fn render(
    snapshot: &CompletedSnapshot,
    workbench_id: &str,
    selected_labels: Option<&[String]>,
    cluster: ClusterOptions,
    contrast_selection: &ContrastSelection,
) -> Option<TrustedFragmentHtml> {
    render_metadata(
        (snapshot, &snapshot.sections),
        workbench_id,
        selected_labels,
        cluster,
        contrast_selection,
        &lingrep_core::fsm::metadata_projection::PatternMetadataSelection::default(),
    )
    .ok()
    .flatten()
}

fn project_patterns(
    snapshot: &CompletedSnapshot,
    metadata: &PatternMetadataSelection,
) -> Result<MetadataProjection, PatternMetadataError> {
    let patterns = crate::section_comparison::metadata_patterns(&snapshot.patterns);
    if metadata.group_by.as_deref() != Some(NAMED_GROUPS) {
        return metadata.project(&patterns);
    }

    let filtered = PatternMetadataSelection {
        filter: metadata.filter.clone(),
        group_by: None,
    }
    .project(&patterns)?;
    let rows = snapshot
        .named_groups
        .iter()
        .filter_map(|(name, keys)| {
            let members = keys
                .iter()
                .map(|key| key.index() as u64)
                .filter(|key| filtered.selected.contains(key))
                .collect::<Vec<_>>();
            (!members.is_empty()).then(|| MetadataRow {
                name: name.clone(),
                members,
            })
        })
        .collect::<Vec<_>>();
    let selected = rows
        .iter()
        .flat_map(|row| row.members.iter().copied())
        .collect::<BTreeSet<_>>();
    Ok(MetadataProjection {
        rows,
        omitted: patterns.len() - selected.len(),
        selected,
    })
}

pub(crate) fn render_metadata(
    (snapshot, sections): (&CompletedSnapshot, &SectionAvailability),
    workbench_id: &str,
    selected_labels: Option<&[String]>,
    cluster: ClusterOptions,
    contrast_selection: &ContrastSelection,
    metadata: &lingrep_core::fsm::metadata_projection::PatternMetadataSelection,
) -> Result<Option<TrustedFragmentHtml>, lingrep_core::fsm::metadata_projection::PatternMetadataError>
{
    let projection = project_patterns(snapshot, metadata)?;
    let labels = available_section_labels(sections);
    if labels.is_empty() {
        return Ok(None);
    }
    let selected = selected_section_labels(labels, selected_labels);
    let has_selection = !selected.is_empty();
    let comparison = has_selection
        .then(|| SectionComparison::projected(sections, Some(&selected), &projection))
        .flatten()
        .map(|mut comparison| {
            if metadata.group_by.is_some() {
                comparison.rows.sort_by(|left, right| {
                    right
                        .displayed_total
                        .cmp(&left.displayed_total)
                        .then_with(|| left.pattern_name.cmp(&right.pattern_name))
                });
            }
            comparison
        });
    let distance = cluster.distance;
    let clustered = comparison.as_ref().map(|comparison| {
        if cluster.minimum_occurrences > 1 {
            comparison.with_minimum_occurrences(cluster.minimum_occurrences)
        } else {
            (comparison.clone(), 0)
        }
    });
    let below_minimum = clustered.as_ref().map_or(0, |(_, omitted)| *omitted);
    let pattern_dendrogram_limit = clustered
        .as_ref()
        .is_some_and(|(comparison, _)| comparison.rows.len() > PATTERN_DENDROGRAM_ROW_LIMIT)
        .then_some(PATTERN_DENDROGRAM_ROW_LIMIT);
    let patterns = clustered
        .as_ref()
        .filter(|_| pattern_dendrogram_limit.is_none())
        .map(|(comparison, _)| Profiles::patterns(comparison, distance));
    let column_profiles = clustered
        .as_ref()
        .map(|(comparison, _)| Profiles::sections(comparison, distance));
    let tree = |p: &Option<Profiles>| {
        p.as_ref()
            .filter(|_| cluster.density.is_none())
            .and_then(Profiles::tree)
    };
    let density = |p: &Option<Profiles>| {
        cluster
            .density
            .zip(p.as_ref())
            .map(|(options, profiles)| profiles.density(options))
    };
    let correspondence = has_selection.then(|| {
        let (table, omitted) = clustered
            .as_ref()
            .ok_or(crate::section_correspondence::NoPlot::EmptyMargins)?;
        let empty_rows = projection.rows.len() - table.rows.len() - omitted;
        CorrespondencePlot::new(table, empty_rows)
    });
    let contrast = comparison
        .as_ref()
        .and_then(|comparison| SectionContrast::new(comparison, contrast_selection));
    Ok(SectionAnalysis {
        comparison_control: render_metadata_scope_control(
            (snapshot, sections),
            workbench_id,
            selected_labels,
            cluster,
            contrast_selection,
            false,
            metadata,
        ),
        grouped: metadata.group_by.is_some(),
        grouped_by_catalog: metadata.group_by.as_deref() == Some(NAMED_GROUPS),
        correspondence: correspondence.as_ref(),
        correspondence_row_limit: crate::section_correspondence::ROW_LIMIT,
        metadata_omitted: projection.omitted,
        pattern_filter: metadata
            .filter
            .as_ref()
            .map_or_default(|(key, value)| format!("{key}={value}")),
        group_patterns_by: metadata.group_by.as_deref().unwrap_or(""),
        workbench_id,
        revision: snapshot.revision.0,
        selected_labels: &selected,
        has_selection,
        has_comparison: comparison.is_some(),
        distance_jensen_shannon: distance == DistanceMetric::JensenShannon,
        distance_cosine: distance == DistanceMetric::Cosine,
        cluster_minimum: cluster.minimum_occurrences,
        density: cluster.density,
        below_minimum,
        pattern_dendrogram_limit,
        comparison: comparison.as_ref(),
        contrast_selection,
        contrast: contrast.as_ref(),
        dendrogram: tree(&patterns).as_ref(),
        density_patterns: density(&patterns),
        section_dendrogram: tree(&column_profiles).as_ref(),
        density_sections: density(&column_profiles),
    }
    .render()
    .ok()
    .map(TrustedFragmentHtml::from_rendered))
}

pub(crate) fn render_metadata_error(
    (snapshot, sections): (&CompletedSnapshot, &SectionAvailability),
    workbench_id: &str,
    selected_labels: Option<&[String]>,
    cluster: ClusterOptions,
    contrast: &ContrastSelection,
    metadata: &lingrep_core::fsm::metadata_projection::PatternMetadataSelection,
    error: &lingrep_core::fsm::metadata_projection::PatternMetadataError,
) -> String {
    use lingrep_core::fsm::metadata_projection::PatternMetadataError;
    let (conflict, arguments) = match error {
        PatternMetadataError::UnknownStringKey(key) => (false, serde_json::json!({"key": key})),
        PatternMetadataError::ConflictingAlias { key, name } => {
            (true, serde_json::json!({"key": key, "name": name}))
        }
    };
    crate::templates::SectionMetadataError {
        control: render_metadata_scope_control(
            (snapshot, sections),
            workbench_id,
            selected_labels,
            cluster,
            contrast,
            false,
            metadata,
        ),
        conflict,
        arguments: arguments.to_string(),
        message: error.to_string(),
    }
    .render()
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{default_labels, render, render_scope_control};
    use crate::corpus_runtime::CorpusIdentity;
    use crate::revision::RevisionId;
    use crate::section_contrast::{ContrastOrder, ContrastSelection};
    use crate::section_dendrogram::{ClusterOptions, DistanceMetric};
    use crate::section_tally::{SectionAvailability, SpanEvent, SpanEvents, build};
    use crate::snapshot::{CompletedSnapshot, PatternDescriptor, PatternKey, authored};

    fn no_contrast() -> ContrastSelection {
        ContrastSelection::default()
    }

    fn snapshot_with_sections() -> CompletedSnapshot {
        let labels = ["methods", "results", "data"].map(|label| lingrep_corpus::SectionCoverage {
            label: label.into(),
            coverage: 1,
        });
        let events = SpanEvents::from_events(
            (0..3)
                .map(|slot| SpanEvent {
                    slot,
                    first: u64::from(slot),
                    end: u64::from(slot) + 1,
                })
                .collect(),
        );
        let mut builder = build(&labels, 3, events).expect("fixture vocabulary fits");
        for index in 0..3 {
            builder
                .observe(
                    u64::try_from(index).unwrap(),
                    &[PatternKey::new(index).unwrap()],
                    &[],
                )
                .unwrap();
        }
        let sections = SectionAvailability::Available(builder.finish().unwrap());
        CompletedSnapshot {
            policy_drops: None,
            definition_coverage: None,
            named_groups: Default::default(),
            search_scope: Default::default(),
            excluded_sentences: 0,
            admission: Default::default(),
            cli_arguments: String::new(),
            revision: RevisionId(1),
            corpus_identity: CorpusIdentity::new("fixture"),
            source: std::sync::Arc::from("fixture := []."),
            run_options: Default::default(),
            patterns: (0..3)
                .map(|index| authored(index, &format!("pattern-{index}"), 1))
                .collect(),
            match_refs: Box::default(),
            result_index: None,
            capture_catalog: Box::default(),
            sections,
            observed_sentences: 3,
            matched_sentences: 0,
            documents: None,
            oversized_omissions: None,
            unavailable_attributes: None,
            vectors_binding: None,
        }
    }

    #[test]
    fn invalid_metadata_selection_renders_an_escaped_localizable_alert_without_counts() {
        use lingrep_core::fsm::metadata_projection::{
            PatternMetadataError, PatternMetadataSelection,
        };
        let snapshot = snapshot_with_sections();
        let selection = PatternMetadataSelection::parse(None, Some("aspect")).unwrap();
        for error in [
            PatternMetadataError::UnknownStringKey("aspect".into()),
            PatternMetadataError::ConflictingAlias {
                key: "aspect".into(),
                name: "<shared>".into(),
            },
        ] {
            let html = super::render_metadata_error(
                (&snapshot, &snapshot.sections),
                "wb",
                None,
                ClusterOptions::default(),
                &no_contrast(),
                &selection,
                &error,
            );
            assert!(html.contains("role=\"alert\""));
            assert!(html.contains("data-i18n-args="));
            assert!(!html.contains("<shared>"));
            assert!(!html.contains("<table"));
        }
    }

    #[test]
    fn metadata_selection_projects_the_table_contrast_and_both_cluster_inputs() {
        use crate::snapshot::PatternMetadataValue;
        use lingrep_core::fsm::metadata_projection::PatternMetadataSelection;
        let mut snapshot = snapshot_with_sections();
        for (index, pattern) in snapshot.patterns.iter_mut().enumerate() {
            pattern.metadata = vec![(
                "aspect".to_owned(),
                PatternMetadataValue::String(
                    if index < 2 { "perfect" } else { "progressive" }.to_owned(),
                ),
            )]
            .into_boxed_slice();
        }
        let selection = PatternMetadataSelection::parse(None, Some("aspect")).unwrap();
        let projection = selection
            .project(&crate::section_comparison::metadata_patterns(
                &snapshot.patterns,
            ))
            .unwrap();
        let original = crate::section_comparison::SectionComparison::selected(
            &snapshot.sections,
            &snapshot.patterns,
            None,
        )
        .unwrap();
        let grouped = crate::section_comparison::SectionComparison::projected(
            &snapshot.sections,
            None,
            &projection,
        )
        .unwrap();
        let perfect = grouped
            .rows
            .iter()
            .find(|row| row.pattern_name == "perfect")
            .unwrap();
        for (index, cell) in perfect.cells.iter().enumerate() {
            assert_eq!(
                cell.count,
                original
                    .rows
                    .iter()
                    .filter(|row| row.pattern_key < 2)
                    .map(|row| row.cells[index].count)
                    .sum::<u64>()
            );
        }
        let html = super::render_metadata(
            (&snapshot, &snapshot.sections),
            "wb",
            None,
            ClusterOptions::default(),
            &no_contrast(),
            &selection,
        )
        .unwrap()
        .unwrap()
        .to_string();
        assert!(html.contains("data-i18n=\"results.pattern_metadata_counts\""));
        assert!(html.contains("value=\"aspect\" selected"));
        assert!(html.contains("name=\"group_patterns_by\" value=\"aspect\""));
        assert!(!html.contains("data-select-pattern="));
        let selection = PatternMetadataSelection::parse(Some("aspect=progressive"), None).unwrap();
        let html = super::render_metadata(
            (&snapshot, &snapshot.sections),
            "wb",
            None,
            ClusterOptions::default(),
            &no_contrast(),
            &selection,
        )
        .unwrap()
        .unwrap()
        .to_string();
        assert!(html.contains("data-pattern-metadata-omitted=\"2\""));
        assert!(html.contains("pattern-2"));
        assert!(!html.contains("data-i18n=\"results.pattern_metadata_counts\""));
        assert!(!html.contains("data-select-pattern=\"0\""));
    }

    #[test]
    fn overlapping_catalog_groups_share_exact_rows_across_the_analyses() {
        use super::PatternMetadataSelection;
        use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};

        let mut snapshot = snapshot_with_sections();
        for (index, pattern) in snapshot.patterns.iter_mut().enumerate() {
            pattern.name = format!("pattern_{index}");
        }
        let compiled = compile_catalog(
            PatternSource::named(
                "groups.lx",
                r#"
groups: ["first", "second"]
pattern_0 := a.
groups: ["first"]
layer: "upper"
pattern_1 := b.
groups: ["second"]
layer: "upper"
pattern_2 := c.
group derived := layer = "upper".
"#,
            ),
            CompileLimits::default(),
        )
        .unwrap();
        snapshot.named_groups = compiled
            .matcher
            .catalog_policy()
            .published_groups()
            .into_iter()
            .map(|(group, names)| {
                let keys = names
                    .into_iter()
                    .map(|name| {
                        snapshot
                            .patterns
                            .iter()
                            .find(|pattern| pattern.name == name)
                            .unwrap()
                            .key
                    })
                    .collect();
                (group.to_owned(), keys)
            })
            .collect();

        let selection = PatternMetadataSelection::parse(None, Some(super::NAMED_GROUPS)).unwrap();
        let projected = super::project_patterns(&snapshot, &selection).unwrap();
        assert_eq!(
            projected
                .rows
                .iter()
                .map(|row| (row.name.as_str(), row.members.as_slice()))
                .collect::<Vec<_>>(),
            [
                ("derived", &[1, 2][..]),
                ("first", &[0, 1][..]),
                ("second", &[0, 2][..])
            ],
        );

        let labels = ["methods", "results", "data"].map(str::to_owned);
        let html = super::render_metadata(
            (&snapshot, &snapshot.sections),
            "wb",
            Some(&labels),
            ClusterOptions::default(),
            &no_contrast(),
            &selection,
        )
        .unwrap()
        .unwrap()
        .to_string();
        assert!(html.contains("value=\"@groups\" selected"));
        assert!(html.contains("data-section-dendrogram-transposed"));
        assert!(html.contains("class=\"correspondence-plot\""));
        for group in ["derived", "first", "second"] {
            assert_eq!(html.matches(&format!("<title>{group}</title>")).count(), 2);
        }
    }

    #[test]
    fn selector_remains_visible_for_26_labels_and_296_patterns() {
        let mut snapshot = snapshot_with_sections();
        let labels = (0..26)
            .map(|index| lingrep_corpus::SectionCoverage {
                label: format!("section-{index}"),
                coverage: 1,
            })
            .collect::<Vec<_>>();
        let events = SpanEvents::from_events(
            (0..26)
                .map(|slot| SpanEvent {
                    slot,
                    first: 0,
                    end: 1,
                })
                .collect(),
        );
        let mut tally = build(&labels, 296, events).expect("ordinary section matrix fits");
        tally
            .observe(0, &[PatternKey::new(295).unwrap()], &[])
            .unwrap();
        snapshot.sections = SectionAvailability::Available(tally.finish().unwrap());
        let scope = render_scope_control(
            &snapshot,
            "wb",
            None,
            ClusterOptions::default(),
            &no_contrast(),
            true,
        )
        .expect("section selector is visible")
        .to_string();
        assert_eq!(scope.matches("name=\"section\"").count(), 26);
        assert!(scope.contains("26 / 26"));
        assert!(scope.contains("hx-post=\"api/section-analysis/wb/1\""));
    }

    #[test]
    fn markdown_defaults_include_imrad_extensions() {
        let labels = [
            "introduction",
            "methods",
            "data",
            "results",
            "discussion",
            "conclusion",
            "future_work",
            "literature_review",
            "subtitle",
            "abstract",
            "caption",
        ]
        .map(str::to_owned);

        assert_eq!(
            default_labels(&labels),
            [
                "introduction",
                "methods",
                "data",
                "results",
                "discussion",
                "conclusion",
                "future_work",
                "literature_review",
            ]
            .map(str::to_owned)
        );
    }

    #[test]
    fn defaults_fall_back_to_all_labels_when_no_preferred_labels_exist() {
        let labels = ["subtitle", "abstract", "caption"].map(str::to_owned);
        assert_eq!(default_labels(&labels), labels);
    }

    #[test]
    fn a_two_section_contrast_renders_its_columns_in_difference_order() {
        let snapshot = snapshot_with_sections();
        let selected = ["methods", "results", "data"].map(str::to_owned);
        let contrast = ContrastSelection {
            reference: Some("methods".into()),
            comparison: Some("results".into()),
            order: ContrastOrder::DifferenceDescending,
        };
        let html = render(
            &snapshot,
            "wb",
            Some(&selected),
            ClusterOptions::default(),
            &contrast,
        )
        .expect("selected labels produce an analysis")
        .to_string();

        assert!(
            html.contains(
                "data-contrast-column=\"difference\" data-i18n=\"results.contrast_col_difference\""
            ),
            "{html}"
        );
        assert!(
            html.contains(
                "data-contrast-column=\"ratio\" data-i18n=\"results.contrast_col_ratio\""
            ),
            "{html}"
        );
        assert!(
            html.contains(
                "data-contrast-column=\"reference\"><span class=\"comparison-label\">methods</span>"
            ),
            "{html}"
        );
        assert!(
            html.contains("data-contrast-column=\"comparison\"><span class=\"comparison-label\">results</span>"),
            "{html}"
        );
        // Each section holds one sentence and pattern-i matched only in section
        // i, so results-only pattern-1 leads, pattern-2 has no occurrence in
        // either, and methods-only pattern-0 trails with a ratio of zero.
        let (_, table) = html
            .split_once("section-contrast\"")
            .expect("the contrast table renders");
        let position = |needle: &str| {
            table
                .find(needle)
                .unwrap_or_else(|| panic!("{needle} in {table}"))
        };
        assert!(position(">pattern-1<") < position(">pattern-2<"));
        assert!(position(">pattern-2<") < position(">pattern-0<"));
        assert!(
            table.contains("data-difference-ppm=\"1000000\">+1,000,000<"),
            "{table}"
        );
        assert!(
            table.contains("data-i18n=\"results.contrast_ratio_unavailable\""),
            "pattern-1 has a zero reference rate: {table}"
        );
        assert!(
            table.contains("data-difference-ppm=\"-1000000\">\u{2212}1,000,000<"),
            "{table}"
        );
        assert!(
            table.contains("<td class=\"comparison-cell\">0.00</td>"),
            "{table}"
        );
        assert!(
            html.contains("<option value=\"methods\" selected>methods</option>"),
            "the reference select keeps its choice: {html}"
        );
        assert!(
            html.contains("name=\"contrast_comparison\" value=\"results\""),
            "the clustering form carries the contrast: {html}"
        );
        let scope = render_scope_control(
            &snapshot,
            "wb",
            Some(&selected),
            ClusterOptions::default(),
            &contrast,
            true,
        )
        .expect("the scope control renders")
        .to_string();
        assert!(
            scope.contains("name=\"contrast_reference\" value=\"methods\""),
            "the scope form carries the contrast: {scope}"
        );
    }

    fn snapshot_with_uneven_patterns() -> CompletedSnapshot {
        let mut snapshot = snapshot_with_sections();
        let labels = ["methods", "results", "data"].map(|label| lingrep_corpus::SectionCoverage {
            label: label.into(),
            coverage: 1,
        });
        let events = SpanEvents::from_events(
            (0..3)
                .map(|slot| SpanEvent {
                    slot,
                    first: u64::from(slot),
                    end: u64::from(slot) + 1,
                })
                .collect(),
        );
        let mut builder = build(&labels, 3, events).expect("fixture vocabulary fits");
        for (sentence, patterns) in [(0, [0, 1]), (1, [0, 1]), (2, [0, 2])] {
            builder
                .observe(
                    sentence,
                    &patterns.map(|key| PatternKey::new(key).unwrap()),
                    &[],
                )
                .unwrap();
        }
        snapshot.sections = SectionAvailability::Available(builder.finish().unwrap());
        snapshot
    }

    #[test]
    fn a_minimum_omits_rarer_patterns_from_trees_and_reports_count() {
        let snapshot = snapshot_with_uneven_patterns();
        let selected = ["methods", "results", "data"].map(str::to_owned);
        let render_with = |minimum_occurrences| {
            render(
                &snapshot,
                "wb",
                Some(&selected),
                ClusterOptions {
                    minimum_occurrences,
                    ..ClusterOptions::default()
                },
                &no_contrast(),
            )
            .expect("selected labels produce an analysis")
            .to_string()
        };

        let all = render_with(1);
        assert!(all.contains("<title>pattern-2</title>"), "{all}");
        assert!(!all.contains("data-cluster-below-minimum"), "{all}");

        let frequent = render_with(2);
        assert!(frequent.contains("<title>pattern-1</title>"), "{frequent}");
        assert!(!frequent.contains("<title>pattern-2</title>"), "{frequent}");
        assert_eq!(
            frequent
                .matches(r#"data-i18n-args='{"n": 1, "min": 2}'"#)
                .count(),
            2,
            "each tree reports the count excluded by the threshold: {frequent}"
        );
        assert!(
            frequent.contains(r#"data-select-pattern="2""#),
            "the distribution table keeps every pattern: {frequent}"
        );
        assert_eq!(
            frequent
                .matches(r#"name="cluster_minimum" value="2""#)
                .count(),
            3,
            "the scope, contrast and clustering forms carry the threshold: {frequent}"
        );
    }

    #[test]
    fn large_comparisons_keep_the_counts_and_section_tree() {
        let mut snapshot = snapshot_with_sections();
        let keys = (0..257)
            .map(|index| PatternKey::new(index).unwrap())
            .collect::<Vec<_>>();
        snapshot.patterns = keys
            .iter()
            .map(|&key| PatternDescriptor {
                key,
                name: format!("pattern-{}", key.index()),
                ..snapshot.patterns[0].clone()
            })
            .collect();
        let labels = ["methods", "results"].map(|label| lingrep_corpus::SectionCoverage {
            label: label.into(),
            coverage: 1,
        });
        let events = SpanEvents::from_events(vec![
            SpanEvent {
                slot: 0,
                first: 0,
                end: 1,
            },
            SpanEvent {
                slot: 1,
                first: 1,
                end: 2,
            },
        ]);
        let mut tally = build(&labels, keys.len(), events).unwrap();
        tally.observe(0, &keys, &[]).unwrap();
        tally.observe(1, &keys[..2], &[]).unwrap();
        snapshot.sections = SectionAvailability::Available(tally.finish().unwrap());

        let render_with = |minimum_occurrences| {
            render(
                &snapshot,
                "wb",
                None,
                ClusterOptions {
                    minimum_occurrences,
                    ..ClusterOptions::default()
                },
                &no_contrast(),
            )
            .unwrap()
            .to_string()
        };
        let all = render_with(1);
        assert!(all.contains("data-correspondence-limit"));
        assert!(all.contains(r#"data-i18n="results.cluster_pattern_limit""#));
        assert!(!all.contains("data-section-dendrogram aria-labelledby"));
        assert!(all.contains("data-section-dendrogram-transposed"));
        assert!(all.contains(r#"data-select-pattern="256""#));

        let frequent = render_with(2);
        assert!(!frequent.contains(r#"data-i18n="results.cluster_pattern_limit""#));
        assert!(frequent.contains("data-section-dendrogram aria-labelledby"));
        assert!(frequent.contains(r#"data-select-pattern="256""#));
    }

    #[test]
    fn explicit_section_and_distance_choices_reach_the_rendered_analysis() {
        let snapshot = snapshot_with_sections();
        let selected = ["results".to_owned(), "data".to_owned()];
        let html = render(
            &snapshot,
            "wb",
            Some(&selected),
            ClusterOptions {
                distance: DistanceMetric::Cosine,
                ..ClusterOptions::default()
            },
            &no_contrast(),
        )
        .expect("selected labels produce an analysis")
        .to_string();

        assert!(html.contains("name=\"section\" value=\"data\""), "{html}");
        assert!(
            html.contains("name=\"section\" value=\"results\""),
            "{html}"
        );
        assert!(
            !html.contains("type=\"hidden\" name=\"section\" value=\"methods\""),
            "the clustering request carries only selected sections: {html}"
        );
        let scope = render_scope_control(
            &snapshot,
            "wb",
            Some(&selected),
            ClusterOptions {
                distance: DistanceMetric::Cosine,
                ..ClusterOptions::default()
            },
            &no_contrast(),
            true,
        )
        .expect("selected labels produce the scope control")
        .to_string();
        assert!(
            !scope.contains("hx-preserve"),
            "OOB updates must replace the selector's selected state: {scope}"
        );
        assert!(scope.contains("hx-swap-oob=\"outerHTML\""), "{scope}");
        assert!(scope.contains("value=\"data\" checked"), "{scope}");
        assert!(scope.contains("value=\"results\" checked"), "{scope}");
        assert!(scope.contains("2 / 3"), "{scope}");
        assert!(scope.contains("value=\"imrad\""), "{scope}");
        assert!(
            scope.contains("name=\"distance\" value=\"cosine\""),
            "{scope}"
        );
        assert!(scope.contains("hx-target=\"#section-analysis\""), "{scope}");
        assert!(
            html.contains("value=\"cosine\" selected"),
            "the requested distance remains selected: {html}"
        );
        assert!(
            html.contains("data-i18n=\"results.cluster_cosine_distance\""),
            "the clustering caption reflects cosine: {html}"
        );
        assert!(html.contains(">data</span>"), "{html}");
        assert!(html.contains(">results</span>"), "{html}");
        assert!(
            !html.contains("<span class=\"comparison-label\">methods</span>"),
            "the excluded section is absent from the comparison columns: {html}"
        );
    }
}
