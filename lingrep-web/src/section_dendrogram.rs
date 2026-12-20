//! Hierarchical clustering (UPGMA) of [`SectionComparison`] over patterns
//! ([`SectionDendrogram::new`]) and over sections
//! ([`SectionDendrogram::by_pattern_profile`]).
//!
//! Computed from [`SectionComparison`] rather than raw section counts so the
//! table and both trees share the same in-scope patterns and sections.

use crate::section_comparison::SectionComparison;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DistanceMetric {
    #[default]
    JensenShannon,
    Cosine,
}

impl DistanceMetric {
    #[must_use]
    pub fn from_form_value(value: Option<&str>) -> Self {
        match value {
            Some("cosine") => Self::Cosine,
            _ => Self::JensenShannon,
        }
    }

    #[must_use]
    pub const fn form_value(self) -> &'static str {
        match self {
            Self::JensenShannon => "jensen-shannon",
            Self::Cosine => "cosine",
        }
    }
}

const ROW_HEIGHT: i64 = 22;
const MIN_LABEL_WIDTH: i64 = 120;
const MAX_LABEL_WIDTH: i64 = 300;
/// Estimated glyph advances in pixels (padded upward without browser font
/// metrics so labels fit within the SVG gutter).
const HALFWIDTH_ADVANCE: i64 = 7;
const FULLWIDTH_ADVANCE: i64 = 13;
const PLOT_WIDTH: i64 = 320;
const AXIS_HEIGHT: i64 = 34;
const LABEL_GAP: i64 = 8;
const TICK_LENGTH: i64 = 5;
const TICK_LABEL_GAP: i64 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterOptions {
    pub distance: DistanceMetric,
    pub density: Option<DensityOptions>,
    /// Patterns with fewer occurrences in the displayed sections are omitted
    /// from both trees. `1` retains all patterns.
    pub minimum_occurrences: u64,
}

impl Default for ClusterOptions {
    fn default() -> Self {
        Self {
            density: None,
            distance: DistanceMetric::default(),
            minimum_occurrences: 1,
        }
    }
}

impl ClusterOptions {
    /// Missing or invalid `distance` and `cluster_minimum` fields use their defaults.
    #[must_use]
    pub fn from_form(distance: Option<&str>, minimum_occurrences: Option<&str>) -> Self {
        Self {
            density: None,
            distance: DistanceMetric::from_form_value(distance),
            minimum_occurrences: minimum_occurrences
                .and_then(|value| value.trim().parse().ok())
                .map_or(1, |minimum: u64| minimum.max(1)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DendrogramLeaf {
    /// Pattern key in the pattern tree, or column index in the section tree.
    pub key: usize,
    /// Full name for the leaf tooltip.
    pub name: String,
    /// Rendered label, truncated with an ellipsis when exceeding the gutter.
    pub label: String,
    /// Vertical center of the leaf row.
    pub y: i64,
    /// Right edge x-coordinate of the label text.
    pub label_x: i64,
    /// Left edge x-coordinate of the leaf stub.
    pub leaf_x: i64,
}

/// One join elbow in the rendered tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DendrogramLink {
    /// SVG `<polyline>` points (`x1,y1 x2,y2 …`) connecting the two children
    /// at the join distance.
    pub points: String,
    /// Formatted join distance for the tooltip.
    pub distance_label: String,
    /// Number of leaves beneath this join.
    pub leaves: usize,
}

/// One labelled tick on the distance axis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DendrogramTick {
    pub x: i64,
    pub label: String,
}

/// Rendered dendrogram layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionDendrogram {
    pub leaves: Vec<DendrogramLeaf>,
    pub links: Vec<DendrogramLink>,
    pub ticks: Vec<DendrogramTick>,
    pub width: i64,
    pub height: i64,
    /// Baseline shared by leaf stubs and the distance axis.
    pub axis_y: i64,
    /// Bottom y-coordinate of axis tick marks.
    pub tick_y: i64,
    /// Baseline y-coordinate of axis tick labels.
    pub tick_label_y: i64,
    /// Entities excluded because their selected profile has no observations.
    /// Patterns with one or more observations are all retained.
    pub entities_without_observations: usize,
    /// True when fewer than two entities have any observations, so no tree was
    /// computed. The band still renders to report the missing data.
    pub insufficient_evidence: bool,
    /// Maximum join distance, placed at the right end of the axis.
    pub max_distance_label: String,
    /// True when all profiles are identical and every join sits at distance
    /// zero.
    pub degenerate: bool,
}

struct Entity {
    key: usize,
    name: String,
    observations: u64,
    counts: Vec<u64>,
}

struct Cluster {
    size: usize,
    node: Node,
}

enum Node {
    Leaf(usize),
    Join {
        left: Box<Node>,
        right: Box<Node>,
        distance: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DensityOptions {
    pub size: usize,
    pub samples: usize,
    pub leaf: bool,
}

#[derive(serde::Serialize)]
pub(crate) struct DensityFit {
    #[serde(skip)]
    pub labels: Vec<i32>,
    links: Vec<(usize, usize, f64)>,
    branches: Vec<(usize, usize, f64)>,
    selected: Vec<usize>,
    pub persistence: Vec<f64>,
    size: usize,
}

impl DensityFit {
    pub fn hierarchy(
        &self,
        names: Vec<String>,
        features: &[String],
        values: &[Vec<f64>],
    ) -> String {
        serde_json::json!({"fit":self,"names":names,"features":features,"values":values})
            .to_string()
    }
}

impl DensityOptions {
    pub(crate) fn fit(
        self,
        distances: &ndarray::Array2<f64>,
    ) -> Result<DensityFit, hdbscan_rs::HdbscanError> {
        use hdbscan_rs::{
            ClusterSelectionMethod, Metric, cluster_selection, condensed_tree, core_distance,
            distance, labels, linkage, mst,
        };
        let data = distances.view();
        distance::precomputed::validate_precomputed(&data)?;
        let n = data.nrows();
        let metric = Metric::Precomputed;
        let (core, nearest) =
            core_distance::compute_core_distances_with_nn(&data, &metric, self.samples);
        let edges = mst::auto_mst(&data, &core.view(), &metric, 1.0, Some(&nearest));
        let mut tree = linkage::mst_to_single_linkage(&edges, n);
        let links = tree.iter().map(|m| (m.left, m.right, m.distance)).collect();
        // hdbscan-rs 0.6.1 takes max(parent lambda, internal lambda) inside a
        // pruned branch. Its points all leave at the parent split (sklearn
        // _condense_tree). Zero these internal lambdas after linkage is fixed.
        for merge in &mut tree {
            if merge.size < self.size {
                merge.distance = f64::INFINITY;
            }
        }
        let condensed = condensed_tree::build_condensed_tree(&tree, n, self.size);
        let selection = cluster_selection::select_clusters(
            &condensed,
            n,
            if self.leaf {
                ClusterSelectionMethod::Leaf
            } else {
                ClusterSelectionMethod::Eom
            },
            0.,
            false,
        );
        let mut selected: Vec<_> = selection
            .selected_clusters
            .iter()
            .copied()
            .filter(|&id| id != n)
            .collect();
        selected.sort_unstable();
        let persistence = if selected.is_empty() {
            Vec::new()
        } else {
            selection.cluster_persistence
        };
        let branches = condensed
            .iter()
            .map(|e| (e.parent, e.child, e.lambda_val.recip()))
            .collect();
        let labels = labels::assign_labels(&condensed, &selection.selected_clusters, n, false, 0.);
        Ok(DensityFit {
            labels,
            links,
            branches,
            selected,
            persistence,
            size: self.size,
        })
    }
}

pub struct DensityResult {
    pub hierarchy: String,
    pub groups: Vec<Vec<String>>,
    pub noise: Vec<String>,
    pub excluded: usize,
    pub insufficient: bool,
    pub failed: bool,
}

pub(crate) struct Profiles {
    features: Vec<String>,
    values: Vec<Vec<f64>>,
    entities: Vec<Entity>,
    distances: Vec<Vec<f64>>,
    excluded: usize,
}

impl SectionDendrogram {
    /// Clusters comparable patterns; returns `None` when there is no comparison.
    #[must_use]
    pub fn new(comparison: &SectionComparison) -> Option<Self> {
        Self::with_distance(comparison, DistanceMetric::JensenShannon)
    }

    #[must_use]
    pub fn with_distance(comparison: &SectionComparison, metric: DistanceMetric) -> Option<Self> {
        Profiles::patterns(comparison, metric).tree()
    }

    /// Transpose of [`new`](Self::new): clusters sections by pattern profile.
    ///
    /// Divides each count by its pattern's displayed total before renormalizing
    /// so high-frequency patterns do not dominate section profiles.
    #[must_use]
    pub fn by_pattern_profile(comparison: &SectionComparison) -> Option<Self> {
        Self::by_pattern_profile_with_distance(comparison, DistanceMetric::JensenShannon)
    }

    #[must_use]
    pub fn by_pattern_profile_with_distance(
        comparison: &SectionComparison,
        metric: DistanceMetric,
    ) -> Option<Self> {
        Profiles::sections(comparison, metric).tree()
    }
}

impl Profiles {
    pub(crate) fn patterns(comparison: &SectionComparison, metric: DistanceMetric) -> Self {
        // Profile each pattern by occurrence rate per section universe rather
        // than raw hit share so a uniform pattern stays flat across unequal
        // section sizes.
        let denominators = comparison
            .columns
            .iter()
            .map(|column| column.universe)
            .collect::<Vec<_>>();
        let entities = comparison
            .rows
            .iter()
            .map(|row| Entity {
                key: row.pattern_key,
                name: row.pattern_name.clone(),
                observations: row.displayed_total,
                counts: row.cells.iter().map(|cell| cell.count).collect(),
            })
            .collect::<Vec<_>>();
        Self::cluster(
            entities,
            &denominators,
            metric,
            comparison.columns.iter().map(|c| c.label.clone()).collect(),
        )
    }

    pub(crate) fn sections(comparison: &SectionComparison, metric: DistanceMetric) -> Self {
        let denominators = comparison
            .rows
            .iter()
            .map(|row| row.displayed_total)
            .collect::<Vec<_>>();
        let entities = comparison
            .columns
            .iter()
            .enumerate()
            .map(|(column, section)| Entity {
                key: column,
                name: section.label.clone(),
                observations: comparison
                    .rows
                    .iter()
                    .filter_map(|row| row.cells.get(column))
                    .map(|cell| cell.count)
                    .sum(),
                counts: comparison
                    .rows
                    .iter()
                    .map(|row| row.cells.get(column).map_or(0, |cell| cell.count))
                    .collect(),
            })
            .collect::<Vec<_>>();
        Self::cluster(
            entities,
            &denominators,
            metric,
            comparison
                .rows
                .iter()
                .map(|r| r.pattern_name.clone())
                .collect(),
        )
    }

    fn cluster(
        mut entities: Vec<Entity>,
        denominators: &[u64],
        metric: DistanceMetric,
        features: Vec<String>,
    ) -> Self {
        // Order by descending observations with `key` as a deterministic
        // tie-breaker.
        entities.sort_by(|left, right| {
            right
                .observations
                .cmp(&left.observations)
                .then_with(|| left.key.cmp(&right.key))
        });

        let total = entities.len();
        entities.retain(|entity| entity.observations > 0);
        let excluded = total - entities.len();
        let profiles = entities
            .iter()
            .map(|entity| profile(&entity.counts, denominators))
            .collect::<Vec<_>>();

        let distances = distance_matrix_with_metric(&profiles, metric);
        Self {
            features,
            values: profiles,
            entities,
            distances,
            excluded,
        }
    }

    pub(crate) fn tree(&self) -> Option<SectionDendrogram> {
        if self.entities.len() + self.excluded < 2 {
            return None;
        }
        if self.entities.len() < 2 {
            return Some(SectionDendrogram::insufficient(self.excluded));
        }
        SectionDendrogram::draw(&self.entities, agglomerate(&self.distances), self.excluded)
    }

    pub(crate) fn density(&self, options: DensityOptions) -> DensityResult {
        let n = self.entities.len();
        let mut result = DensityResult {
            hierarchy: String::new(),
            groups: Vec::new(),
            noise: Vec::new(),
            excluded: self.excluded,
            insufficient: n / 2 < options.size || n < options.samples,
            failed: false,
        };
        if result.insufficient {
            return result;
        }
        let distances =
            ndarray::Array2::from_shape_fn(
                (n, n),
                |(i, j)| if i == j { 0.0 } else { self.distances[i][j] },
            );
        let fit = match options.fit(&distances) {
            Ok(labels) => labels,
            Err(error) => {
                tracing::warn!(%error, "HDBSCAN failed");
                result.failed = true;
                return result;
            }
        };
        let mut groups = std::collections::BTreeMap::<i32, Vec<String>>::new();
        result.hierarchy = fit.hierarchy(
            self.entities.iter().map(|e| e.name.clone()).collect(),
            &self.features,
            &self.values,
        );
        for (item, label) in self.entities.iter().zip(fit.labels) {
            if label < 0 {
                result.noise.push(item.name.clone());
            } else {
                groups.entry(label).or_default().push(item.name.clone());
            }
        }
        result.groups = groups.into_values().collect();
        result
    }
}

impl SectionDendrogram {
    fn insufficient(entities_without_observations: usize) -> Self {
        Self {
            leaves: Vec::new(),
            links: Vec::new(),
            ticks: Vec::new(),
            width: 0,
            height: 0,
            axis_y: 0,
            tick_y: 0,
            tick_label_y: 0,
            entities_without_observations,
            insufficient_evidence: true,
            max_distance_label: format_distance(0.0),
            degenerate: false,
        }
    }

    fn draw(ranked: &[Entity], tree: Node, entities_without_observations: usize) -> Option<Self> {
        // In-order traversal prevents crossing elbows.
        let mut order = Vec::new();
        collect_leaves(&tree, &mut order);

        let widest = order
            .iter()
            .map(|leaf| text_width(&ranked[*leaf].name))
            .max()
            .unwrap_or(0);
        let label_width = (widest + LABEL_GAP).clamp(MIN_LABEL_WIDTH, MAX_LABEL_WIDTH);

        let mut positions = vec![0i64; ranked.len()];
        let leaves = order
            .iter()
            .enumerate()
            .map(|(row, leaf)| {
                let y = ROW_HEIGHT / 2 + i64::try_from(row).unwrap_or(i64::MAX) * ROW_HEIGHT;
                positions[*leaf] = y;
                let name = ranked[*leaf].name.clone();
                DendrogramLeaf {
                    key: ranked[*leaf].key,
                    label: truncate_to(&name, label_width - LABEL_GAP),
                    name,
                    y,
                    label_x: label_width - LABEL_GAP,
                    leaf_x: label_width,
                }
            })
            .collect::<Vec<_>>();

        let max_distance = max_distance(&tree);
        let degenerate = max_distance <= f64::EPSILON;
        let mut links = Vec::new();
        layout(&tree, &positions, max_distance, label_width, &mut links);

        let ticks = if degenerate {
            Vec::new()
        } else {
            (0..=4i32)
                .map(|step| DendrogramTick {
                    x: label_width + PLOT_WIDTH * i64::from(step) / 4,
                    label: format_distance(max_distance * f64::from(step) / 4.0),
                })
                .collect()
        };

        let axis_y = i64::try_from(leaves.len()).unwrap_or(i64::MAX) * ROW_HEIGHT;
        Some(Self {
            leaves,
            links,
            ticks,
            width: label_width + PLOT_WIDTH + 12,
            height: axis_y + AXIS_HEIGHT,
            axis_y,
            tick_y: axis_y + TICK_LENGTH,
            tick_label_y: axis_y + TICK_LENGTH + TICK_LABEL_GAP,
            entities_without_observations,
            insufficient_evidence: false,
            max_distance_label: format_distance(max_distance),
            degenerate,
        })
    }
}

/// Divides each count by its matching denominator and renormalizes the rates
/// to sum to 1 so profiles reflect relative shape rather than total frequency.
fn profile(counts: &[u64], denominators: &[u64]) -> Vec<f64> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a count or universe large enough to lose precision here is far past any corpus this draws, and the result is a drawn proportion"
    )]
    let rates = counts
        .iter()
        .zip(denominators.iter())
        .map(|(count, denominator)| {
            if *denominator == 0 {
                0.0
            } else {
                *count as f64 * f64::from(RATE_SCALE) / *denominator as f64
            }
        })
        .collect::<Vec<_>>();
    let total = rates.iter().sum::<f64>();
    if total <= 0.0 {
        return vec![0.0; counts.len()];
    }
    rates.iter().map(|rate| rate / total).collect()
}

/// Rate scaling factor (parts per million); cancels during renormalization.
const RATE_SCALE: u32 = 1_000_000;

/// Symmetric Jensen–Shannon distance (square root of base-2 divergence) in
/// `[0, 1]`.
fn jensen_shannon(left: &[f64], right: &[f64]) -> f64 {
    let divergence = left
        .iter()
        .zip(right.iter())
        .map(|(p, q)| {
            let mean = (p + q) / 2.0;
            entropy_term(*p, mean) + entropy_term(*q, mean)
        })
        .sum::<f64>()
        / 2.0;
    // Clamp floating-point rounding drift before taking the square root.
    divergence.clamp(0.0, 1.0).sqrt()
}

pub(crate) fn cosine_distance(left: &[f64], right: &[f64]) -> f64 {
    let left_norm = left.iter().map(|value| value * value).sum::<f64>().sqrt();
    let right_norm = right.iter().map(|value| value * value).sum::<f64>().sqrt();
    if left_norm <= f64::EPSILON || right_norm <= f64::EPSILON {
        return if left_norm <= f64::EPSILON && right_norm <= f64::EPSILON {
            0.0
        } else {
            1.0
        };
    }
    let dot = left
        .iter()
        .zip(right)
        .map(|(left, right)| left * right)
        .sum::<f64>();
    1.0 - (dot / (left_norm * right_norm)).clamp(-1.0, 1.0)
}

/// `p * log2(p / mean)`, and `0` where `p` is, since `0 log 0` is `0`.
fn entropy_term(p: f64, mean: f64) -> f64 {
    if p <= 0.0 || mean <= 0.0 {
        return 0.0;
    }
    p * (p / mean).log2()
}

fn distance_matrix_with_metric(profiles: &[Vec<f64>], metric: DistanceMetric) -> Vec<Vec<f64>> {
    profiles
        .iter()
        .map(|left| {
            profiles
                .iter()
                .map(|right| match metric {
                    DistanceMetric::JensenShannon => jensen_shannon(left, right),
                    DistanceMetric::Cosine => cosine_distance(left, right),
                })
                .collect()
        })
        .collect()
}

/// Average-linkage (UPGMA) clustering using the weighted-average distance
/// recurrence.
fn agglomerate(distances: &[Vec<f64>]) -> Node {
    let mut clusters = (0..distances.len())
        .map(|leaf| Cluster {
            size: 1,
            node: Node::Leaf(leaf),
        })
        .collect::<Vec<_>>();
    let mut distances = distances.to_vec();

    while clusters.len() > 1 {
        let mut best = (0usize, 1usize, f64::INFINITY);
        for (left, row) in distances.iter().enumerate() {
            for (right, &candidate) in row.iter().enumerate().skip(left + 1) {
                // Strict `<` breaks equal-distance ties by index order.
                if candidate < best.2 {
                    best = (left, right, candidate);
                }
            }
        }
        let (left, right, distance) = best;
        let left_size = clusters[left].size;
        let right_size = clusters[right].size;
        let merged_size = left_size + right_size;
        #[expect(
            clippy::cast_precision_loss,
            reason = "cluster sizes are bounded by the number of in-memory profiles"
        )]
        let (left_weight, right_weight, merged_weight) =
            (left_size as f64, right_size as f64, merged_size as f64);
        let mut merged = Some(Cluster {
            size: merged_size,
            node: Node::Join {
                left: Box::new(std::mem::replace(
                    &mut clusters[left].node,
                    Node::Leaf(usize::MAX),
                )),
                right: Box::new(std::mem::replace(
                    &mut clusters[right].node,
                    Node::Leaf(usize::MAX),
                )),
                distance,
            },
        });

        // Keep surviving clusters in index order, replacing `left` with the
        // join so equal-distance ties remain deterministic.
        let old_len = clusters.len();
        let mut old_indices = Vec::with_capacity(old_len - 1);
        let mut next_clusters = Vec::with_capacity(old_len - 1);
        for (index, cluster) in clusters.iter().enumerate() {
            if index == left {
                old_indices.push(None);
                next_clusters.push(merged.take().expect("one join is inserted"));
            } else if index != right {
                old_indices.push(Some(index));
                next_clusters.push(Cluster {
                    size: cluster.size,
                    node: Node::Leaf(usize::MAX),
                });
            }
        }
        for (next, old) in next_clusters.iter_mut().zip(&old_indices) {
            if let Some(old) = old {
                next.node = std::mem::replace(&mut clusters[*old].node, Node::Leaf(usize::MAX));
            }
        }

        let next_len = next_clusters.len();
        let mut next_distances = vec![vec![0.0; next_len]; next_len];
        for row in 0..next_len {
            for column in (row + 1)..next_len {
                let value = match (old_indices[row], old_indices[column]) {
                    (Some(old_row), Some(old_column)) => distances[old_row][old_column],
                    (None, Some(other)) | (Some(other), None) => {
                        (left_weight * distances[left][other]
                            + right_weight * distances[right][other])
                            / merged_weight
                    }
                    (None, None) => 0.0,
                };
                next_distances[row][column] = value;
                next_distances[column][row] = value;
            }
        }
        clusters = next_clusters;
        distances = next_distances;
    }

    clusters.pop().expect("at least one cluster survives").node
}

fn collect_leaves(node: &Node, out: &mut Vec<usize>) {
    match node {
        Node::Leaf(leaf) => out.push(*leaf),
        Node::Join { left, right, .. } => {
            collect_leaves(left, out);
            collect_leaves(right, out);
        }
    }
}

fn max_distance(node: &Node) -> f64 {
    match node {
        Node::Leaf(_) => 0.0,
        Node::Join {
            left,
            right,
            distance,
        } => distance.max(max_distance(left)).max(max_distance(right)),
    }
}

/// Places one subtree in post-order, appends its join links, and returns its
/// `(x, y)` anchor.
fn layout(
    node: &Node,
    positions: &[i64],
    max: f64,
    label_width: i64,
    links: &mut Vec<DendrogramLink>,
) -> (i64, i64) {
    match node {
        Node::Leaf(leaf) => (label_width, positions[*leaf]),
        Node::Join {
            left,
            right,
            distance,
        } => {
            let (left_x, left_y) = layout(left, positions, max, label_width, links);
            let (right_x, right_y) = layout(right, positions, max, label_width, links);
            let x = label_width + scale_distance(*distance, max);
            let y = i64::midpoint(left_y, right_y);
            let mut leaves = Vec::new();
            collect_leaves(node, &mut leaves);
            links.push(DendrogramLink {
                points: format!("{left_x},{left_y} {x},{left_y} {x},{right_y} {right_x},{right_y}"),
                distance_label: format_distance(*distance),
                leaves: leaves.len(),
            });
            (x, y)
        }
    }
}

/// A distance as pixels along the plot, `0` when every join sits at zero.
fn scale_distance(distance: f64, max: f64) -> i64 {
    if max <= f64::EPSILON {
        return 0;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the ratio is clamped to the unit interval, so the product is a pixel count inside the plot"
    )]
    let scaled = ((distance / max).clamp(0.0, 1.0) * PLOT_WIDTH as f64).round() as i64;
    scaled
}

fn format_distance(distance: f64) -> String {
    format!("{distance:.2}")
}

/// Estimates rendered label width in pixels using separate ASCII and non-ASCII
/// glyph advances.
fn text_width(text: &str) -> i64 {
    text.chars()
        .map(|character| {
            if character.is_ascii() {
                HALFWIDTH_ADVANCE
            } else {
                FULLWIDTH_ADVANCE
            }
        })
        .sum()
}

/// Returns `text` or its longest prefix fitting `width` with a trailing
/// ellipsis.
pub(super) fn truncate_to(text: &str, width: i64) -> String {
    if text_width(text) <= width {
        return text.to_owned();
    }
    let budget = width - FULLWIDTH_ADVANCE;
    let mut used = 0;
    let mut kept = String::new();
    for character in text.chars() {
        let advance = if character.is_ascii() {
            HALFWIDTH_ADVANCE
        } else {
            FULLWIDTH_ADVANCE
        };
        if used + advance > budget {
            break;
        }
        used += advance;
        kept.push(character);
    }
    kept.push('…');
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::section_comparison::{ComparisonCell, ComparisonColumn, ComparisonRow};

    fn row(key: usize, name: &str, counts: &[u64]) -> ComparisonRow {
        ComparisonRow {
            pattern_key: key,
            pattern_name: name.to_owned(),
            cells: counts
                .iter()
                .map(|count| ComparisonCell {
                    count: *count,
                    intensity: 0,
                    rate_tenths: 0,
                    rate_label: String::new(),
                })
                .collect(),
            displayed_total: counts.iter().sum(),
        }
    }

    fn comparison(rows: Vec<ComparisonRow>) -> SectionComparison {
        let columns = (0..rows[0].cells.len())
            .map(|index| ComparisonColumn {
                label: format!("s{index}"),
                universe: 100,
            })
            .collect();
        SectionComparison {
            columns,
            rows,
            hidden_sections: 0,
            max_count: 0,
        }
    }

    #[test]
    fn a_pruned_pair_leaves_at_the_split_without_inflating_child_stability() {
        let x: [f64; 9] = [0., 0.1, 1.1, 2.6, 3.6, 3.7, 13.7, 14., 14.3];
        let distances = ndarray::Array2::from_shape_fn((9, 9), |(i, j)| (x[i] - x[j]).abs());
        let labels = DensityOptions {
            leaf: false,
            size: 3,
            samples: 2,
        }
        .fit(&distances)
        .unwrap()
        .labels;
        assert!(labels.iter().all(|&l| l >= 0));
        assert_ne!(labels[0], labels[6]);
        assert_eq!(labels[..6], [labels[0]; 6]);
        assert_eq!(labels[6..], [labels[6]; 3]);
    }

    #[test]
    fn leaf_selection_splits_a_persistent_parent_and_keeps_the_same_tree() {
        let x: [f64; 9] = [0., 1., 2., 3.2, 4.2, 5.2, 20., 21., 22.];
        let d = ndarray::Array2::from_shape_fn((9, 9), |(i, j)| (x[i] - x[j]).abs());
        let options = DensityOptions {
            size: 3,
            samples: 2,
            leaf: false,
        };
        let eom = options.fit(&d).unwrap();
        let leaf = DensityOptions {
            leaf: true,
            ..options
        }
        .fit(&d)
        .unwrap();
        assert_eq!(eom.labels[0], eom.labels[5]);
        assert_ne!(leaf.labels[0], leaf.labels[5]);
        assert_eq!(eom.selected.len(), 2);
        assert_eq!(leaf.selected.len(), 3);
        assert_eq!(leaf.links, eom.links);
        assert_eq!(leaf.links.len(), 8);
        assert_eq!(leaf.links[0].2, 1.);
        assert_eq!(leaf.branches, eom.branches);
    }

    #[test]
    fn density_matches_sklearn_1_7_2_precomputed_eom() {
        let counts = [
            [90, 3, 7],
            [86, 5, 9],
            [84, 9, 7],
            [1, 93, 6],
            [3, 94, 3],
            [5, 94, 1],
            [1, 0, 99],
            [0, 0, 0],
        ];
        let table = comparison(
            counts
                .iter()
                .enumerate()
                .map(|(i, r)| row(i, &i.to_string(), r))
                .collect(),
        );
        for metric in [DistanceMetric::Cosine, DistanceMetric::JensenShannon] {
            let matrix = Profiles::patterns(&table, metric);
            let result = matrix.density(DensityOptions {
                leaf: false,
                size: 3,
                samples: 3,
            });
            assert_eq!(result.excluded, 1);
            assert_eq!(result.noise, ["6"]);
            let mut groups = result.groups;
            groups.sort();
            assert_eq!(groups, [["0", "1", "2"], ["3", "4", "5"]]);
            let sparse = matrix.density(DensityOptions {
                leaf: false,
                size: 3,
                samples: 4,
            });
            assert!(sparse.groups.is_empty());
            assert_eq!(sparse.noise.len(), 7);
            assert!(
                matrix
                    .density(DensityOptions {
                        leaf: false,
                        size: 4,
                        samples: 2
                    })
                    .insufficient
            );
        }
    }

    fn distance(link: &DendrogramLink) -> f64 {
        link.distance_label.parse().expect("a formatted distance")
    }

    fn order(dendrogram: &SectionDendrogram) -> Vec<&str> {
        dendrogram
            .leaves
            .iter()
            .map(|leaf| leaf.name.as_str())
            .collect()
    }

    #[test]
    fn frequency_does_not_separate_two_identical_profiles() {
        let dendrogram = SectionDendrogram::new(&comparison(vec![
            row(0, "rare", &[3, 3]),
            row(1, "common", &[500, 500]),
            row(2, "skewed", &[10, 0]),
        ]))
        .expect("three comparable patterns");

        let flat = dendrogram
            .links
            .iter()
            .find(|link| link.leaves == 2)
            .expect("a two-leaf join");
        assert_eq!(
            flat.distance_label, "0.00",
            "the two flat patterns join at zero however far apart their counts are"
        );
    }

    #[test]
    fn a_pattern_tracking_section_sizes_is_flat_under_the_rate() {
        let columns = vec![
            ComparisonColumn {
                label: "big".to_owned(),
                universe: 9_000,
            },
            ComparisonColumn {
                label: "small".to_owned(),
                universe: 1_000,
            },
        ];
        let dendrogram = SectionDendrogram::new(&SectionComparison {
            columns,
            rows: vec![
                row(0, "wide", &[90, 10]),
                row(1, "narrow", &[1_800, 200]),
                row(2, "specialist", &[90, 100]),
            ],
            hidden_sections: 0,
            max_count: 1_800,
        })
        .expect("three comparable patterns");

        let flat = dendrogram
            .links
            .iter()
            .find(|link| link.leaves == 2)
            .expect("a two-leaf join");
        assert_eq!(
            flat.distance_label, "0.00",
            "two patterns at a constant rate across both sections are one point"
        );
        let root = dendrogram.links.last().unwrap();
        assert_eq!(root.leaves, 3);
        assert!(
            distance(root) > 0.0,
            "the specialist joins them from a distance: {}",
            root.distance_label
        );
    }

    #[test]
    fn two_patterns_sharing_no_section_join_at_the_maximum() {
        let dendrogram = SectionDendrogram::new(&comparison(vec![
            row(0, "left", &[10, 0]),
            row(1, "right", &[0, 10]),
        ]))
        .expect("two comparable patterns");

        assert_eq!(dendrogram.links.len(), 1);
        assert_eq!(dendrogram.links[0].distance_label, "1.00");
        assert_eq!(dendrogram.max_distance_label, "1.00");
        assert!(!dendrogram.degenerate);
    }

    #[test]
    fn patterns_alike_join_before_the_group_they_differ_from() {
        let dendrogram = SectionDendrogram::new(&comparison(vec![
            row(0, "methods_a", &[90, 10]),
            row(1, "results_a", &[10, 90]),
            row(2, "methods_b", &[88, 12]),
            row(3, "results_b", &[12, 88]),
        ]))
        .expect("four comparable patterns");

        let names = order(&dendrogram);
        let position = |name: &str| names.iter().position(|leaf| *leaf == name).unwrap();
        assert_eq!(
            position("methods_a").abs_diff(position("methods_b")),
            1,
            "the two methods patterns are adjacent leaves: {names:?}"
        );
        assert_eq!(
            position("results_a").abs_diff(position("results_b")),
            1,
            "and so are the two results patterns: {names:?}"
        );

        assert_eq!(dendrogram.links.len(), 3);
        let root = dendrogram.links.last().unwrap();
        assert_eq!(root.leaves, 4, "the deepest link joins everything");
        assert!(
            dendrogram
                .links
                .iter()
                .filter(|link| link.leaves == 2)
                .all(|link| distance(link) < distance(root)),
            "the across-group join is deeper than the within-group ones: {:?}",
            dendrogram
                .links
                .iter()
                .map(|link| &link.distance_label)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn every_link_spans_only_the_leaves_beneath_it() {
        let dendrogram = SectionDendrogram::new(&comparison(vec![
            row(0, "a", &[9, 1, 0]),
            row(1, "b", &[8, 2, 0]),
            row(2, "c", &[0, 1, 9]),
            row(3, "d", &[0, 2, 8]),
            row(4, "e", &[3, 4, 3]),
        ]))
        .expect("five comparable patterns");

        let rows = dendrogram.leaves.len();
        for link in &dendrogram.links {
            let ys = link
                .points
                .split(' ')
                .map(|point| point.split(',').nth(1).unwrap().parse::<i64>().unwrap())
                .collect::<Vec<_>>();
            let span = (ys.iter().max().unwrap() - ys.iter().min().unwrap()) / ROW_HEIGHT + 1;
            assert!(
                span <= i64::try_from(rows).unwrap(),
                "a link spans more rows than the tree has"
            );
            assert!(
                span <= i64::try_from(link.leaves).unwrap(),
                "a join of {} leaves is drawn across {span} rows",
                link.leaves
            );
        }
    }

    #[test]
    fn identical_profiles_everywhere_are_reported_as_degenerate() {
        let dendrogram = SectionDendrogram::new(&comparison(vec![
            row(0, "a", &[4, 6]),
            row(1, "b", &[2, 3]),
            row(2, "c", &[40, 60]),
        ]))
        .expect("three comparable patterns");

        assert!(dendrogram.degenerate);
        assert!(
            dendrogram.ticks.is_empty(),
            "an axis with no range labels nothing"
        );
        assert_eq!(dendrogram.max_distance_label, "0.00");
    }

    #[test]
    fn more_than_forty_patterns_are_all_clustered() {
        let rows = (0..43)
            .map(|index| {
                let weight = u64::try_from(index).unwrap() + 1;
                row(index, &format!("p{index:02}"), &[weight, weight * 2])
            })
            .collect::<Vec<_>>();
        let dendrogram = SectionDendrogram::new(&comparison(rows)).expect("plenty to compare");

        assert_eq!(dendrogram.leaves.len(), 43);
        assert_eq!(dendrogram.entities_without_observations, 0);
        assert!(order(&dendrogram).contains(&"p00"));
    }

    #[test]
    fn a_pattern_with_one_observation_is_retained() {
        let rows = vec![
            row(0, "plenty", &[60, 10]),
            row(1, "enough", &[10, 60]),
            row(2, "one-hit", &[1, 0]),
        ];
        let dendrogram = SectionDendrogram::new(&comparison(rows)).expect("three profiles");

        assert_eq!(dendrogram.leaves.len(), 3);
        assert!(order(&dendrogram).contains(&"one-hit"));
        assert_eq!(dendrogram.entities_without_observations, 0);
    }

    #[test]
    fn no_data_profiles_are_reported_when_fewer_than_two_can_be_clustered() {
        let rows = vec![row(0, "empty-a", &[0, 0]), row(1, "empty-b", &[0, 0])];
        let dendrogram = SectionDendrogram::new(&comparison(rows)).expect("the band still renders");

        assert!(dendrogram.insufficient_evidence);
        assert!(dendrogram.leaves.is_empty());
        assert_eq!(dendrogram.entities_without_observations, 2);
    }

    #[test]
    fn sections_cluster_by_which_patterns_occur_in_them() {
        let rows = vec![row(0, "p", &[80, 40, 10]), row(1, "q", &[20, 10, 80])];
        let mut table = comparison(rows);
        table.columns[0].label = "alike".to_owned();
        table.columns[1].label = "twin".to_owned();
        table.columns[2].label = "apart".to_owned();
        let dendrogram =
            SectionDendrogram::by_pattern_profile(&table).expect("three sections cluster");

        assert_eq!(dendrogram.leaves.len(), 3);
        let closest = dendrogram
            .links
            .iter()
            .min_by(|left, right| distance(left).total_cmp(&distance(right)))
            .expect("a first join");
        assert_eq!(closest.leaves, 2, "the first join is a pair");
        assert!(
            distance(closest) <= f64::EPSILON,
            "two sections of the same composition are one point, not {}",
            closest.distance_label
        );
        let names = order(&dendrogram);
        let alike = names.iter().position(|name| *name == "alike").unwrap();
        let twin = names.iter().position(|name| *name == "twin").unwrap();
        assert_eq!(
            alike.abs_diff(twin),
            1,
            "the pair is drawn adjacent: {names:?}"
        );
    }

    #[test]
    fn a_section_composed_like_the_catalog_is_flat_under_the_profile() {
        let rows = vec![row(0, "p", &[900, 100]), row(1, "q", &[90, 10])];
        let table = comparison(rows);
        let profiles = table
            .columns
            .iter()
            .enumerate()
            .map(|(column, _)| {
                profile(
                    &table
                        .rows
                        .iter()
                        .map(|row| row.cells[column].count)
                        .collect::<Vec<_>>(),
                    &table
                        .rows
                        .iter()
                        .map(|row| row.displayed_total)
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>();
        for section in &profiles {
            for share in section {
                assert!(
                    (share - 0.5).abs() < 1e-9,
                    "a proportional section is uniform, got {section:?}"
                );
            }
        }
    }

    #[test]
    fn a_name_too_long_for_the_gutter_is_cut_and_kept_in_full() {
        let long = "実験手法についての非常に長いパターン名前".repeat(3);
        let dendrogram = SectionDendrogram::new(&comparison(vec![
            row(0, &long, &[9, 1]),
            row(1, "b", &[1, 9]),
        ]))
        .expect("two comparable patterns");

        let leaf = dendrogram
            .leaves
            .iter()
            .find(|leaf| leaf.name == long)
            .expect("the long-named leaf");
        assert!(leaf.label.ends_with('…'), "cut: {}", leaf.label);
        assert!(leaf.label.chars().count() < long.chars().count());
        assert_eq!(leaf.name, long, "the full name survives for a tooltip");
        assert!(
            leaf.leaf_x <= MAX_LABEL_WIDTH,
            "the gutter stops widening at its own limit"
        );
        assert!(dendrogram.width > leaf.leaf_x, "the plot is still drawn");
    }

    #[test]
    fn short_names_use_minimum_label_gutter() {
        let dendrogram = SectionDendrogram::new(&comparison(vec![
            row(0, "a", &[9, 1]),
            row(1, "b", &[1, 9]),
        ]))
        .expect("two comparable patterns");
        assert_eq!(dendrogram.leaves[0].leaf_x, MIN_LABEL_WIDTH);
    }

    #[test]
    fn one_comparable_pattern_is_not_a_tree() {
        let comparison = SectionComparison {
            columns: vec![ComparisonColumn {
                label: "methods".to_owned(),
                universe: 10,
            }],
            rows: vec![row(0, "a", &[3])],
            hidden_sections: 0,
            max_count: 3,
        };
        assert!(SectionDendrogram::new(&comparison).is_none());
    }

    #[test]
    fn the_same_comparison_always_draws_the_same_tree() {
        let build = || {
            SectionDendrogram::new(&comparison(vec![
                row(0, "a", &[5, 5, 0]),
                row(1, "b", &[5, 5, 0]),
                row(2, "c", &[0, 5, 5]),
                row(3, "d", &[1, 1, 1]),
            ]))
            .expect("four comparable patterns")
        };
        assert_eq!(build(), build());
    }
}
