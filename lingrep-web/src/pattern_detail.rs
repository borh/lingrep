#[cfg(any(test, feature = "testing"))]
use crate::section_tally::build;
use crate::section_tally::surface::{SurfaceRefusal, SurfaceSections};
use crate::section_tally::{SectionAvailability, SectionRefusal, SectionSlot};
use crate::snapshot::PatternKey;

pub(crate) const FIRST_PAGE: usize = 100;
pub const SURFACE_OVERVIEW_LIMIT: usize = 19;

/// Minimum section row count above which the UI displays section search and
/// ordering controls. Section lists are never truncated.
pub const SECTION_TOOLS_THRESHOLD: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedHitText {
    pub reference_ordinal: usize,
    pub left: String,
    pub key: String,
    pub right: String,
    pub section_labels: Box<[String]>,
    pub in_chain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SurfaceVariation {
    pub index: usize,
    pub form: String,
    /// Corpus sentence count when [`PatternDetailProjection::variations_are_exact`]
    /// is `true`, or retained hit count otherwise.
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceTail {
    pub variation_count: usize,
    pub match_count: usize,
    /// Tail share of the sum of all listed variation counts, in tenths of a percent.
    pub share_percentage_tenths: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionCount {
    pub index: usize,
    pub label: String,
    pub count: usize,
    /// Total sentences observed in this section, used as the rate denominator
    /// when filtering by surface.
    pub universe: u64,
    /// Tenths of one occurrence per million sentences in this section.
    pub rate_tenths: u64,
    /// `rate_tenths` formatted with one decimal place.
    pub rate_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainSectionComparison {
    Unavailable,
    Refused,
    Counted(Vec<ChainSectionRate>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainSectionRate {
    pub label: String,
    pub universe: u64,
    pub overall: u64,
    pub in_chain: u64,
    pub overall_rate: String,
    pub in_chain_rate: String,
}

impl ChainSectionComparison {
    fn project(sections: &SectionAvailability, pattern: PatternKey) -> Self {
        let SectionAvailability::Available(tally) = sections else {
            return Self::Unavailable;
        };
        if tally.chain_counts_refused(pattern) {
            return Self::Refused;
        }
        let mut rows = tally
            .slots()
            .iter()
            .enumerate()
            .filter_map(|(slot, section)| {
                let SectionSlot::Label(label) = section else {
                    return None;
                };
                let universe = tally.universe(slot);
                if universe == 0 {
                    return None;
                }
                let overall = tally.count(pattern, slot);
                let in_chain = tally.chain_count(pattern, slot)?;
                let overall_tenths = rate_tenths(saturate(overall), universe);
                Some((
                    overall_tenths,
                    ChainSectionRate {
                        label: label.clone(),
                        universe,
                        overall,
                        in_chain,
                        overall_rate: rate_label(overall_tenths),
                        in_chain_rate: rate_label(rate_tenths(saturate(in_chain), universe)),
                    },
                ))
            })
            .collect::<Vec<_>>();
        if rows.is_empty() {
            return Self::Unavailable;
        }
        rows.sort_by(|(left_rate, left), (right_rate, right)| {
            right_rate
                .cmp(left_rate)
                .then_with(|| left.label.cmp(&right.label))
        });
        Self::Counted(rows.into_iter().map(|(_, row)| row).collect())
    }
}

/// Counts and rate for sentences carrying no section label.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoSectionCount {
    pub count: usize,
    pub universe: u64,
    pub rate_tenths: u64,
    pub rate_label: String,
}

/// Section counts split by matched surface, aligned to the rendered section rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceSectionMatrix {
    /// `variations × (sections + 1)`, with the unlabelled slot last.
    rows: Vec<Vec<u64>>,
    width: usize,
}

impl SurfaceSectionMatrix {
    /// One variation's counts, aligned to the rendered rows.
    #[must_use]
    pub fn row(&self, variation: usize) -> Option<&[u64]> {
        self.rows.get(variation).map(Vec::as_slice)
    }

    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Serializes the matrix as `{"<variation>": [...]}`.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut json = String::from("{");
        for (variation, row) in self.rows.iter().enumerate() {
            if variation > 0 {
                json.push(',');
            }
            json.push('"');
            json.push_str(&variation.to_string());
            json.push_str("\":[");
            for (position, count) in row.iter().enumerate() {
                if position > 0 {
                    json.push(',');
                }
                json.push_str(&count.to_string());
            }
            json.push(']');
        }
        json.push('}');
        json
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedHit {
    pub has_overlaps: bool,
    pub reference_ordinal: usize,
    pub variation_index: usize,
    pub left: String,
    pub key: String,
    pub right: String,
    pub section_labels: Box<[String]>,
    pub section_indices: Box<[usize]>,
    pub in_chain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternDetailProjection {
    pub overlap_hits: usize,
    pub overlap_names: Vec<String>,
    pub variations: Vec<SurfaceVariation>,
    /// `true` when `variations` reflects corpus-wide counts rather than the
    /// retained sample.
    pub variations_are_exact: bool,
    pub overview_len: usize,
    pub max_count: usize,
    pub tail: Option<SurfaceTail>,
    pub hits: Vec<ProjectedHit>,
    /// Sections with nonzero counts for this pattern, ordered by rate then label.
    pub sections: Vec<SectionCount>,
    pub chain_sections: ChainSectionComparison,
    pub no_section: NoSectionCount,
    /// Largest rate across `sections` and `no_section`, used to scale bars.
    pub max_section_rate_tenths: u64,
    /// Largest raw count across `sections` and `no_section`.
    pub max_section_count: usize,
    /// Section counts split by matched surface, when available.
    pub surface_sections: Option<SurfaceSectionMatrix>,
    /// Reason surface cross-tabulation was omitted, when section counts are available.
    pub surface_sections_refused: Option<SurfaceRefusal>,
    /// Present when the corpus label vocabulary exceeded the section counting
    /// limit; `sections` is then empty.
    pub section_unavailable: Option<SectionRefusal>,
    /// Total distinct section labels recorded across the corpus, independent of
    /// this pattern's matches.
    pub corpus_section_labels: usize,
    /// Whether retained hits have section labels, independently of corpus-wide section counts or projection availability.
    pub has_hit_sections: bool,
}

pub(crate) struct HitDimensions<'a> {
    variations: std::collections::HashMap<&'a str, usize>,
    sections: std::collections::HashMap<&'a str, usize>,
}
impl<'a> HitDimensions<'a> {
    pub fn new(variations: &'a [SurfaceVariation], sections: &'a [SectionCount]) -> Self {
        Self {
            variations: variations
                .iter()
                .map(|v| (v.form.as_str(), v.index))
                .collect(),
            sections: sections
                .iter()
                .map(|v| (v.label.as_str(), v.index))
                .collect(),
        }
    }
    pub fn project(&self, hits: Vec<RetainedHitText>) -> Vec<ProjectedHit> {
        hits.into_iter()
            .map(|hit| ProjectedHit {
                has_overlaps: false,
                reference_ordinal: hit.reference_ordinal,
                variation_index: self
                    .variations
                    .get(hit.key.as_str())
                    .copied()
                    .unwrap_or(usize::MAX),
                section_indices: hit
                    .section_labels
                    .iter()
                    .filter_map(|l| self.sections.get(l.as_str()).copied())
                    .collect(),
                left: hit.left,
                key: hit.key,
                right: hit.right,
                section_labels: hit.section_labels,
                in_chain: hit.in_chain,
            })
            .collect()
    }
}

impl PatternDetailProjection {
    pub fn overview(&self) -> &[SurfaceVariation] {
        &self.variations[..self.overview_len]
    }

    pub fn section_tools(&self) -> bool {
        self.sections.len() > SECTION_TOOLS_THRESHOLD
    }

    /// Projects one pattern's retained hits alongside corpus-wide section and
    /// surface counts.
    ///
    /// Exact section and surface counts can exceed the number of retained KWIC
    /// hits.
    pub fn new(
        hits: Vec<RetainedHitText>,
        sections: &SectionAvailability,
        pattern: PatternKey,
    ) -> Self {
        use std::collections::HashMap;

        // Preserve input availability before `sections` is shadowed below.
        let availability = sections;

        let (surface_rows, surface_sections_refused) = match availability {
            SectionAvailability::VocabularyTooLarge(_) => (None, None),
            SectionAvailability::Available(tally) => match tally.surfaces(pattern) {
                SurfaceSections::Refused(reason) => (None, Some(reason.clone())),
                SurfaceSections::Counted {
                    surfaces,
                    counts,
                    totals,
                    slots,
                } => {
                    let rows = surfaces
                        .iter()
                        .zip(totals)
                        .enumerate()
                        .map(|(i, (form, &total))| {
                            (
                                form.as_ref(),
                                (saturate(total), &counts[i * slots..(i + 1) * slots]),
                            )
                        })
                        .collect::<HashMap<_, _>>();
                    (Some(rows), None)
                }
            },
        };
        // Fall back to the retained sample if any retained surface is missing from the exact table.
        let exact = surface_rows
            .as_ref()
            .filter(|rows| hits.iter().all(|hit| rows.contains_key(hit.key.as_str())));
        let variations_are_exact = exact.is_some();
        let mut variations = if let Some(rows) = exact {
            rows.iter()
                .map(|(&form, &(count, _))| (form.to_owned(), count))
                .collect::<Vec<_>>()
        } else {
            let mut sampled = HashMap::<&str, usize>::new();
            for hit in &hits {
                *sampled.entry(&hit.key).or_default() += 1;
            }
            sampled
                .into_iter()
                .map(|(form, count)| (form.to_owned(), count))
                .collect()
        };
        variations.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        let variations = variations
            .into_iter()
            .enumerate()
            .map(|(index, (form, count))| SurfaceVariation { index, form, count })
            .collect::<Vec<_>>();
        let overview_len = variations.len().min(SURFACE_OVERVIEW_LIMIT);
        // Sum the listed variation counts rather than retained hits so percentages stay within 0..=100 in exact mode.
        let listed_total = variations
            .iter()
            .map(|entry| entry.count)
            .fold(0usize, usize::saturating_add);
        let tail = (variations.len() > overview_len).then(|| SurfaceTail {
            variation_count: variations.len() - overview_len,
            match_count: variations[overview_len..]
                .iter()
                .map(|entry| entry.count)
                .sum(),
            share_percentage_tenths: 0,
        });
        let tail = tail.map(|mut tail| {
            tail.share_percentage_tenths = (tail.match_count as u128 * 1_000
                + listed_total as u128 / 2)
                .checked_div(listed_total as u128)
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or(0);
            tail
        });
        let max_count = variations.first().map_or(0, |entry| entry.count);

        let has_hit_sections = hits.iter().any(|hit| !hit.section_labels.is_empty());

        let corpus_section_labels = match sections {
            SectionAvailability::VocabularyTooLarge(refusal) => refusal.labels,
            SectionAvailability::Available(tally) => tally
                .slots()
                .iter()
                .filter(|descriptor| matches!(descriptor, SectionSlot::Label(_)))
                .count(),
        };

        let section_unavailable = match sections {
            SectionAvailability::VocabularyTooLarge(refusal) => Some(refusal.clone()),
            SectionAvailability::Available(_) => None,
        };
        // Carry original slot indices because display order differs from storage order and `surface_sections` indexes by slot.
        let (ordered_sections, no_section) = match sections {
            SectionAvailability::VocabularyTooLarge(_) => (Vec::new(), NoSectionCount::default()),
            SectionAvailability::Available(tally) => {
                let counted = tally
                    .slots()
                    .iter()
                    .enumerate()
                    .filter_map(|(slot, descriptor)| match descriptor {
                        SectionSlot::Label(label) => Some((
                            label.clone(),
                            slot,
                            saturate(tally.count(pattern, slot)),
                            tally.universe(slot),
                        )),
                        SectionSlot::None => None,
                    })
                    .filter(|(_, _, count, _)| *count > 0)
                    .collect::<Vec<_>>();
                let none = tally
                    .slots()
                    .iter()
                    .position(|descriptor| matches!(descriptor, SectionSlot::None))
                    .map_or_default(|slot| {
                        let count = saturate(tally.count(pattern, slot));
                        let universe = tally.universe(slot);
                        let rate_tenths = rate_tenths(count, universe);
                        NoSectionCount {
                            count,
                            universe,
                            rate_tenths,
                            rate_label: rate_label(rate_tenths),
                        }
                    });
                (counted, none)
            }
        };
        let mut ordered_sections = ordered_sections
            .into_iter()
            .map(|(label, slot, count, universe)| {
                (label, slot, count, universe, rate_tenths(count, universe))
            })
            .collect::<Vec<_>>();
        ordered_sections
            .sort_by(|left, right| right.4.cmp(&left.4).then_with(|| left.0.cmp(&right.0)));
        let section_slots = ordered_sections
            .iter()
            .map(|(_, slot, ..)| *slot)
            .collect::<Vec<_>>();
        let sections = ordered_sections
            .into_iter()
            .enumerate()
            .map(
                |(index, (label, _, count, universe, rate_tenths))| SectionCount {
                    index,
                    label,
                    count,
                    universe,
                    rate_tenths,
                    rate_label: rate_label(rate_tenths),
                },
            )
            .collect::<Vec<_>>();
        let max_section_rate_tenths = sections
            .iter()
            .map(|section| section.rate_tenths)
            .max()
            .unwrap_or(0)
            .max(no_section.rate_tenths);
        let max_section_count = sections
            .iter()
            .map(|section| section.count)
            .max()
            .unwrap_or(0)
            .max(no_section.count);

        // Project surface counts onto the rendered section order, with the unlabelled slot last.
        let none_slot = match availability {
            SectionAvailability::Available(tally) => tally
                .slots()
                .iter()
                .position(|descriptor| matches!(descriptor, SectionSlot::None)),
            SectionAvailability::VocabularyTooLarge(_) => None,
        };
        let surface_sections = surface_rows.map(|by_form| {
            let width = section_slots.len() + usize::from(none_slot.is_some());
            let rows = variations
                .iter()
                .map(|variation| {
                    let counts = by_form
                        .get(variation.form.as_str())
                        .map_or(&[][..], |(_, row)| *row);
                    section_slots
                        .iter()
                        .copied()
                        .chain(none_slot)
                        .map(|slot| counts.get(slot).copied().unwrap_or(0))
                        .collect()
                })
                .collect();
            SurfaceSectionMatrix { rows, width }
        });

        let hits = HitDimensions::new(&variations, &sections).project(hits);
        Self {
            overlap_hits: 0,
            overlap_names: Vec::new(),
            variations,
            variations_are_exact,
            overview_len,
            max_count,
            tail,
            hits,
            sections,
            chain_sections: ChainSectionComparison::project(availability, pattern),
            no_section,
            max_section_rate_tenths,
            max_section_count,
            surface_sections,
            surface_sections_refused,
            section_unavailable,
            corpus_section_labels,
            has_hit_sections,
        }
    }
}

/// Clamps `u64` counts to `usize::MAX` for template arithmetic.
fn saturate(count: u64) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}

/// Tenths of one occurrence per million sentences, rounded half up (returns `0`
/// when `universe == 0`).
fn rate_tenths(count: usize, universe: u64) -> u64 {
    if universe == 0 {
        return 0;
    }
    let numerator = count as u128 * 10_000_000 + u128::from(universe) / 2;
    u64::try_from(numerator / u128::from(universe)).unwrap_or(u64::MAX)
}

fn rate_label(tenths: u64) -> String {
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// Builds a test-only `SectionAvailability` derived directly from `hits`, one
/// sentence per hit.
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn sample_sections(hits: &[RetainedHitText]) -> SectionAvailability {
    use std::collections::BTreeSet;

    use crate::section_tally::{SpanEvent, SpanEvents};

    let labels = hits
        .iter()
        .flat_map(|hit| hit.section_labels.iter().cloned())
        .collect::<BTreeSet<_>>();
    let vocabulary = labels
        .iter()
        .map(|label| lingrep_corpus::SectionCoverage {
            label: label.clone(),
            coverage: 1,
        })
        .collect::<Vec<_>>();
    let slot_of = labels
        .iter()
        .enumerate()
        .map(|(slot, label)| (label.clone(), slot as u32))
        .collect::<std::collections::HashMap<_, _>>();
    let mut events = Vec::new();
    for (ordinal, hit) in hits.iter().enumerate() {
        let mut slots = hit
            .section_labels
            .iter()
            .filter_map(|label| slot_of.get(label).copied())
            .collect::<Vec<_>>();
        slots.sort_unstable();
        slots.dedup();
        for slot in slots {
            events.push(SpanEvent {
                slot,
                first: ordinal as u64,
                end: ordinal as u64 + 1,
            });
        }
    }
    let mut builder = build(&vocabulary, 1, SpanEvents::from_events(events))
        .expect("a sample's own vocabulary fits the retained ceiling");
    let key = PatternKey::new(0).expect("pattern zero exists");
    for (ordinal, hit) in hits.iter().enumerate() {
        builder
            .observe(ordinal as u64, &[key], &[(key, hit.key.clone())])
            .expect("a sample-derived stream is ordered and non-overlapping");
    }
    SectionAvailability::Available(
        builder
            .finish()
            .expect("a sample-derived stream ends cleanly"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(hits: Vec<RetainedHitText>) -> PatternDetailProjection {
        let sections = sample_sections(&hits);
        PatternDetailProjection::new(hits, &sections, PatternKey::new(0).unwrap())
    }

    fn hit(ordinal: usize, key: impl Into<String>) -> RetainedHitText {
        RetainedHitText {
            reference_ordinal: ordinal,
            left: format!("left-{ordinal}"),
            key: key.into(),
            right: format!("right-{ordinal}"),
            section_labels: Box::new([]),
            in_chain: false,
        }
    }

    #[test]
    fn threads_section_labels_into_projected_hits() {
        let mut labelled = hit(0, "乙");
        labelled.section_labels = Box::new(["methods".to_string()]);
        let projected = project(vec![labelled]);
        assert_eq!(&*projected.hits[0].section_labels, &["methods".to_string()]);
    }

    #[test]
    fn preserves_retention_order_and_assigns_sorted_variation_identity() {
        let projected = project(vec![hit(0, "乙"), hit(1, "甲"), hit(2, "乙")]);
        assert_eq!(
            projected
                .variations
                .iter()
                .map(|variation| (&*variation.form, variation.count))
                .collect::<Vec<_>>(),
            vec![("乙", 2), ("甲", 1)]
        );
        assert_eq!(projected.max_count, 2);
        assert_eq!(
            projected
                .hits
                .iter()
                .map(|hit| (hit.reference_ordinal, hit.variation_index))
                .collect::<Vec<_>>(),
            vec![(0, 0), (1, 1), (2, 0)]
        );
    }

    #[test]
    fn caps_overview_and_aggregates_hundreds_of_singletons() {
        let projected = project(
            (0..250)
                .map(|index| hit(index, format!("表層{index:03}")))
                .collect(),
        );
        assert_eq!(projected.overview_len, 19);
        assert_eq!(
            projected.tail,
            Some(SurfaceTail {
                variation_count: 231,
                match_count: 231,
                share_percentage_tenths: 924,
            })
        );
        assert_eq!(projected.variations.len(), 250);
    }

    fn hit_in(ordinal: usize, key: &str, sections: &[&str]) -> RetainedHitText {
        let mut value = hit(ordinal, key);
        value.section_labels = sections.iter().map(|s| (*s).to_string()).collect();
        value
    }

    fn hit_sections(ordinal: usize, labels: Vec<String>) -> RetainedHitText {
        let mut value = hit(ordinal, "k");
        value.section_labels = labels.into();
        value
    }

    #[test]
    fn counts_section_membership_and_separates_the_no_section_bucket() {
        let projection = project(vec![
            hit_in(0, "α", &["methods", "results"]),
            hit_in(1, "β", &["methods"]),
            hit(2, "γ"),
        ]);
        let by_label = |label: &str| {
            projection
                .sections
                .iter()
                .find(|s| s.label == label)
                .map(|s| s.count)
        };
        assert_eq!(by_label("methods"), Some(2));
        assert_eq!(by_label("results"), Some(1));
        assert_eq!(projection.no_section.count, 1);
    }

    #[test]
    fn orders_sections_by_count_then_label_and_assigns_stable_indices() {
        let projection = project(vec![
            hit_in(0, "α", &["b"]),
            hit_in(1, "β", &["a"]),
            hit_in(2, "γ", &["a"]),
        ]);
        assert_eq!(
            projection
                .sections
                .iter()
                .map(|s| (s.index, s.label.as_str(), s.count))
                .collect::<Vec<_>>(),
            vec![(0, "a", 2), (1, "b", 1)]
        );
    }

    #[test]
    fn projects_each_hits_section_indices_over_the_whole_list() {
        let mut hits = Vec::new();
        for index in 0..19 {
            hits.push(hit_sections(index * 2, vec![format!("s{index:02}")]));
            hits.push(hit_sections(index * 2 + 1, vec![format!("s{index:02}")]));
        }
        hits.push(hit_sections(38, vec!["rarest".to_string()]));
        let projection = project(hits);
        assert_eq!(projection.sections.len(), 20);
        let rarest = projection
            .sections
            .iter()
            .find(|s| s.label == "rarest")
            .expect("every section is drawn");
        let rare_hit = projection
            .hits
            .iter()
            .find(|h| h.reference_ordinal == 38)
            .unwrap();
        assert_eq!(&*rare_hit.section_indices, &[rarest.index]);
    }

    #[test]
    fn every_section_is_drawn_and_the_tools_follow_the_list_length() {
        let mut hits = Vec::new();
        for index in 0..25 {
            hits.push(hit_sections(index, vec![format!("s{index:02}")]));
        }
        let projection = project(hits);
        assert_eq!(projection.sections.len(), 25);
        assert!(projection.section_tools());

        let short = project(vec![hit_in(0, "α", &["only"])]);
        assert_eq!(short.sections.len(), 1);
        assert!(
            !short.section_tools(),
            "one row is not a list worth searching"
        );
    }

    #[test]
    fn max_section_count_spans_sections_and_no_section() {
        let projection = project(vec![
            hit_in(0, "α", &["methods"]),
            hit_in(1, "β", &["methods"]),
            hit_in(2, "γ", &["methods"]),
            hit(3, "δ"),
            hit(4, "ε"),
        ]);
        assert_eq!(projection.max_section_count, 3);
    }

    #[test]
    fn max_section_count_spans_every_drawn_row() {
        let hits = (0..25)
            .map(|index| hit_sections(index, vec![format!("s{index:02}")]))
            .collect();
        let projection = project(hits);
        assert_eq!(projection.sections.len(), 25);
        assert_eq!(projection.max_section_count, 1);
    }

    #[test]
    fn the_kwic_section_column_follows_the_retained_hits_not_the_corpus() {
        let sections = sections_with(&["methods"], &[(0, 4_000)]);
        let unlabelled =
            PatternDetailProjection::new(vec![hit(0, "α")], &sections, PatternKey::new(0).unwrap());
        assert!(
            !unlabelled.sections.is_empty(),
            "the corpus has the section"
        );
        assert!(
            !unlabelled.has_hit_sections,
            "but no retained row has a label to show in the column"
        );

        let rejected = PatternDetailProjection::new(
            vec![hit_in(0, "α", &["methods"])],
            &SectionAvailability::VocabularyTooLarge(SectionRefusal {
                labels: 9,
                patterns: 9,
            }),
            PatternKey::new(0).unwrap(),
        );
        assert!(rejected.sections.is_empty());
        assert!(
            rejected.has_hit_sections,
            "a rejected section distribution preserves the rows' own labels"
        );
    }

    #[test]
    fn max_surface_count_excludes_a_dominant_tail() {
        let hits = (0..25)
            .map(|index| hit(index, format!("s{index:02}")))
            .collect();
        let projection = project(hits);
        assert_eq!(projection.tail.as_ref().unwrap().match_count, 6);
        assert_eq!(projection.max_count, 1);
    }

    /// Builds section counts over `labels` where pattern 0 matches `count`
    /// non-overlapping sentences per `(slot, count)` pair.
    fn sections_with(labels: &[&str], counts: &[(u32, u64)]) -> SectionAvailability {
        use crate::section_tally::{SpanEvent, SpanEvents};

        let coverage = labels
            .iter()
            .map(|label| lingrep_corpus::SectionCoverage {
                label: (*label).to_string(),
                coverage: 1,
            })
            .collect::<Vec<_>>();
        let mut events = Vec::new();
        let mut cursor = 0u64;
        for (slot, count) in counts {
            events.push(SpanEvent {
                slot: *slot,
                first: cursor,
                end: cursor + count,
            });
            cursor += count;
        }
        let mut builder = build(&coverage, 1, SpanEvents::from_events(events))
            .expect("the fixture vocabulary fits");
        for ordinal in 0..cursor {
            builder
                .observe(ordinal, &[PatternKey::new(0).unwrap()], &[])
                .unwrap();
        }
        SectionAvailability::Available(builder.finish().expect("the fixture stream ends cleanly"))
    }

    #[test]
    fn a_pattern_lists_only_the_labels_its_hits_touch() {
        let sections = sections_with(&["methods", "results", "discussion"], &[(0, 7)]);
        let projection = PatternDetailProjection::new(
            vec![hit_in(0, "α", &["methods"])],
            &sections,
            PatternKey::new(0).unwrap(),
        );
        assert!(projection.section_unavailable.is_none());
        assert_eq!(
            projection.sections.len(),
            1,
            "zero-count slots are filtered, not listed as empty rows"
        );
        assert_eq!(projection.sections[0].label, "methods");
        assert_eq!(
            projection.sections[0].count, 7,
            "the corpus-exact count, not the one-hit sample"
        );
    }

    /// Builds section counts where each `(label, universe, matched, surface)`
    /// entry holds `universe` sentences and pattern 0 matches the first `matched`.
    fn sections_with_rates(entries: &[(&str, u64, u64, &str)]) -> SectionAvailability {
        use crate::section_tally::{SpanEvent, SpanEvents};

        let coverage = entries
            .iter()
            .map(|(label, ..)| lingrep_corpus::SectionCoverage {
                label: (*label).to_string(),
                coverage: 1,
            })
            .collect::<Vec<_>>();
        let mut events = Vec::new();
        let mut cursor = 0u64;
        for (slot, (_, universe, _, _)) in entries.iter().enumerate() {
            events.push(SpanEvent {
                slot: slot as u32,
                first: cursor,
                end: cursor + universe,
            });
            cursor += universe;
        }
        let mut builder = build(&coverage, 1, SpanEvents::from_events(events))
            .expect("the fixture vocabulary fits");
        let key = PatternKey::new(0).unwrap();
        let mut ordinal = 0u64;
        for (_, universe, matched, surface) in entries {
            let matching = [key];
            let staged = [(key, (*surface).to_string())];
            for index in 0..*universe {
                let hit = index < *matched;
                let keys: &[PatternKey] = if hit { &matching } else { &[] };
                let surfaces: &[(PatternKey, String)] = if hit { &staged } else { &[] };
                builder.observe(ordinal, keys, surfaces).unwrap();
                ordinal += 1;
            }
        }
        SectionAvailability::Available(builder.finish().expect("the fixture stream ends cleanly"))
    }

    #[test]
    fn sections_are_ordered_by_rate_then_label() {
        let sections = sections_with(&["methods", "results"], &[(0, 3), (1, 9)]);
        let projection = PatternDetailProjection::new(
            vec![hit_in(0, "α", &["methods"])],
            &sections,
            PatternKey::new(0).unwrap(),
        );
        assert_eq!(
            projection
                .sections
                .iter()
                .map(|s| s.label.as_str())
                .collect::<Vec<_>>(),
            vec!["methods", "results"],
        );
        assert_eq!(projection.sections[0].count, 3);
        assert_eq!(projection.sections[1].count, 9);
        for section in &projection.sections {
            assert_eq!(section.rate_label, "1000000.0", "every sentence matched");
        }
    }

    #[test]
    fn a_bigger_section_with_more_hits_can_still_have_the_lower_rate() {
        let sections =
            sections_with_rates(&[("methods", 100, 20, "α"), ("results", 4_000, 80, "α")]);
        let projection = PatternDetailProjection::new(
            vec![hit_in(0, "α", &["methods"])],
            &sections,
            PatternKey::new(0).unwrap(),
        );
        let rows = &projection.sections;
        assert_eq!(rows[0].label, "methods");
        assert_eq!(rows[0].count, 20);
        assert_eq!(rows[0].rate_label, "200000.0");
        assert_eq!(rows[1].label, "results");
        assert_eq!(rows[1].count, 80, "four times the hits");
        assert_eq!(rows[1].rate_label, "20000.0", "and a tenth of the rate");
        assert_eq!(
            projection.max_section_rate_tenths, rows[0].rate_tenths,
            "the bars are scaled against the largest rate, not the largest count"
        );
    }

    /// Builds single-section counts where pattern 0 matches each `(surface, count)`
    /// entry in `count` sentences.
    fn sections_with_surfaces(entries: &[(&str, u64)]) -> SectionAvailability {
        use crate::section_tally::{SpanEvent, SpanEvents};

        let total = entries.iter().map(|(_, count)| count).sum::<u64>();
        let coverage = vec![lingrep_corpus::SectionCoverage {
            label: "methods".to_string(),
            coverage: 1,
        }];
        let events = vec![SpanEvent {
            slot: 0,
            first: 0,
            end: total,
        }];
        let mut builder = build(&coverage, 1, SpanEvents::from_events(events))
            .expect("a one-label vocabulary fits");
        let key = PatternKey::new(0).unwrap();
        let mut ordinal = 0;
        for (surface, count) in entries {
            for _ in 0..*count {
                let staged = [(key, (*surface).to_string())];
                builder.observe(ordinal, &[key], &staged).unwrap();
                ordinal += 1;
            }
        }
        SectionAvailability::Available(builder.finish().expect("the stream ends cleanly"))
    }

    #[test]
    fn the_variation_list_counts_the_corpus_rather_than_the_retained_sample() {
        let sections = sections_with_surfaces(&[("控えめ", 20), ("目立つ", 4)]);
        let hits = vec![
            hit_in(0, "控えめ", &["methods"]),
            hit_in(1, "目立つ", &["methods"]),
            hit_in(2, "目立つ", &["methods"]),
            hit_in(3, "目立つ", &["methods"]),
        ];
        let projection = PatternDetailProjection::new(hits, &sections, PatternKey::new(0).unwrap());
        assert!(projection.variations_are_exact);
        assert_eq!(
            projection
                .variations
                .iter()
                .map(|variation| (variation.form.as_str(), variation.count))
                .collect::<Vec<_>>(),
            vec![("控えめ", 20), ("目立つ", 4)],
            "corpus sentences, in corpus order"
        );
        assert_eq!(
            projection.max_count, 20,
            "the bars are scaled against the corpus maximum"
        );
        assert_eq!(
            projection
                .hits
                .iter()
                .map(|hit| hit.variation_index)
                .collect::<Vec<_>>(),
            vec![0, 1, 1, 1],
            "every retained hit still selects its own row"
        );
    }

    #[test]
    fn a_pattern_whose_surfaces_were_rejected_falls_back_to_the_sample() {
        let huge = "a".repeat(crate::section_tally::SURFACE_CEILING_BYTES);
        let sections = sections_with_surfaces(&[("形000", 1), (&huge, 1)]);
        let hits = vec![hit_in(0, "形000", &["methods"])];
        let projection = PatternDetailProjection::new(hits, &sections, PatternKey::new(0).unwrap());
        assert!(!projection.variations_are_exact);
        assert_eq!(
            projection.variations.len(),
            1,
            "the retained sample's own list"
        );
        assert_eq!(projection.variations[0].count, 1);
    }

    #[test]
    fn a_retained_surface_missing_from_the_cross_tabulation_falls_back_whole() {
        let sections = sections_with_surfaces(&[("控えめ", 20)]);
        let projection = PatternDetailProjection::new(
            vec![hit_in(0, "見えない", &["methods"])],
            &sections,
            PatternKey::new(0).unwrap(),
        );
        assert!(!projection.variations_are_exact);
        assert_eq!(
            projection
                .variations
                .iter()
                .map(|variation| variation.form.as_str())
                .collect::<Vec<_>>(),
            vec!["見えない"],
            "the sample's list, not the corpus's plus a fabricated row"
        );
    }

    #[test]
    fn the_surface_matrix_is_aligned_with_the_projected_rows() {
        let sections =
            sections_with_rates(&[("methods", 100, 20, "した"), ("results", 100, 5, "する")]);
        let projection = PatternDetailProjection::new(
            vec![
                hit_in(0, "した", &["methods"]),
                hit_in(1, "する", &["results"]),
            ],
            &sections,
            PatternKey::new(0).unwrap(),
        );
        let matrix = projection
            .surface_sections
            .as_ref()
            .expect("a two-surface pattern is well within the vocabulary limit");
        assert_eq!(matrix.width(), projection.sections.len() + 1);
        let position = |label: &str| {
            projection
                .sections
                .iter()
                .position(|section| section.label == label)
                .expect("the label is projected")
        };
        let variation = |form: &str| {
            projection
                .variations
                .iter()
                .position(|entry| entry.form == form)
                .expect("the variation is projected")
        };
        let した = matrix.row(variation("した")).expect("a row per variation");
        assert_eq!(した[position("methods")], 20);
        assert_eq!(した[position("results")], 0);
        let する = matrix.row(variation("する")).expect("a row per variation");
        assert_eq!(する[position("methods")], 0);
        assert_eq!(する[position("results")], 5);
        assert_eq!(した[matrix.width() - 1], 0);
        assert_eq!(projection.no_section.count, 0);
        assert!(projection.surface_sections_refused.is_none());
    }

    #[test]
    fn every_offered_variation_has_a_matrix_row() {
        let sections = sections_with_rates(&[("methods", 40, 10, "α"), ("results", 40, 10, "β")]);
        let projection = PatternDetailProjection::new(
            vec![hit_in(0, "α", &["methods"]), hit_in(1, "β", &["results"])],
            &sections,
            PatternKey::new(0).unwrap(),
        );
        let matrix = projection.surface_sections.as_ref().expect("counted");
        for variation in &projection.variations {
            let row = matrix
                .row(variation.index)
                .unwrap_or_else(|| panic!("no row for {}", variation.form));
            assert!(
                row.iter().sum::<u64>() > 0,
                "{} was counted somewhere",
                variation.form
            );
        }
    }

    #[test]
    fn a_pattern_past_the_surface_limit_reaches_the_projection_as_a_reason() {
        let huge = "a".repeat(crate::section_tally::SURFACE_CEILING_BYTES);
        let sections = sections_with_rates(&[("methods", 2, 1, "s0"), ("results", 2, 1, &huge)]);
        let projection = PatternDetailProjection::new(
            vec![hit_in(0, "s0", &["methods"])],
            &sections,
            PatternKey::new(0).unwrap(),
        );
        assert!(projection.surface_sections.is_none());
        assert_eq!(
            projection.surface_sections_refused,
            Some(crate::section_tally::SurfaceRefusal::BudgetExhausted)
        );
        assert!(
            !projection.sections.is_empty(),
            "the section panel is unaffected when surface cross-tabulation is rejected"
        );
    }

    #[test]
    fn a_rejected_vocabulary_reaches_the_projection_as_a_reason() {
        let refusal = SectionRefusal {
            labels: 1_200,
            patterns: 40,
        };
        let projection = PatternDetailProjection::new(
            vec![hit_in(0, "α", &["methods"])],
            &SectionAvailability::VocabularyTooLarge(refusal.clone()),
            PatternKey::new(0).unwrap(),
        );
        assert_eq!(projection.section_unavailable, Some(refusal));
        assert!(
            projection.sections.is_empty(),
            "a rejected projection lists no sections rather than falling back to the sample"
        );
        assert!(
            projection.hits[0].section_indices.is_empty(),
            "a hit's membership ids resolve against the projected rows, of which \
             there are none — indexing a missing label would panic the handler"
        );
    }

    #[test]
    fn an_exact_count_may_exceed_the_retained_hits_it_filters() {
        let sections = sections_with(&["methods"], &[(0, 12_431)]);
        let projection = PatternDetailProjection::new(
            vec![hit_in(0, "α", &["methods"])],
            &sections,
            PatternKey::new(0).unwrap(),
        );
        assert_eq!(projection.sections[0].count, 12_431);
        assert_eq!(projection.hits.len(), 1);
        assert_eq!(
            &*projection.hits[0].section_indices,
            &[0],
            "the row still filters to the section it belongs to"
        );
    }

    #[test]
    fn no_sections_when_no_hit_carries_a_label() {
        let projection = project(vec![hit(0, "α"), hit(1, "β")]);
        assert!(projection.sections.is_empty());
        assert_eq!(projection.no_section.count, 2);
    }
}
