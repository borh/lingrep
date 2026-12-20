use super::section_comparison::SectionComparison;

pub(super) const ROW_LIMIT: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoPlot {
    RowLimit,
    EmptyMargins,
    InsufficientRank,
    NonConvergent,
}

#[derive(Debug)]
struct Fit {
    inertia_share: [f64; 2],
    rows: Vec<(usize, [f64; 2])>,
    columns: Vec<(usize, [f64; 2])>,
}

#[derive(Debug)]
pub(super) struct CorrespondencePlot {
    pub axis_x: String,
    pub axis_y: String,
    pub points: Vec<PlotPoint>,
    pub empty_rows: usize,
    pub empty_columns: usize,
}

#[derive(Debug)]
pub(super) struct PlotPoint {
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub coordinate_x: String,
    pub coordinate_y: String,
    pub section: bool,
    pub caption: Option<PlotLabel>,
}

#[derive(Debug)]
pub(super) struct PlotLabel {
    pub text: String,
    pub y: f64,
}

impl CorrespondencePlot {
    pub(super) fn new(table: &SectionComparison, empty_rows: usize) -> Result<Self, NoPlot> {
        let rows = table
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.displayed_total != 0)
            .take(ROW_LIMIT + 1)
            .collect::<Vec<_>>();
        if rows.len() > ROW_LIMIT {
            return Err(NoPlot::RowLimit);
        }
        let counts = rows
            .iter()
            .map(|(_, row)| row.cells.iter().map(|cell| cell.count).collect())
            .collect::<Vec<_>>();
        let fit = fit(&counts)?;
        let empty_rows = empty_rows + table.rows.len() - fit.rows.len();
        let empty_columns = table.columns.len() - fit.columns.len();
        let row_count = fit.rows.len();
        let max = fit
            .rows
            .iter()
            .chain(&fit.columns)
            .flat_map(|(_, coords)| coords.iter().map(|value| value.abs()))
            .fold(0.0f64, f64::max);
        let scale = 155.0 / max;
        let make_point = |label: &str, [x, y]: [f64; 2], section| PlotPoint {
            label: label.to_owned(),
            x: 340.0 + scale * x,
            y: 185.0 - scale * y,
            coordinate_x: format!("{x:.4}"),
            coordinate_y: format!("{y:.4}"),
            section,
            caption: None,
        };
        let mut points = fit
            .rows
            .into_iter()
            .map(|(index, coords)| make_point(&rows[index].1.pattern_name, coords, false))
            .chain(
                fit.columns
                    .into_iter()
                    .map(|(index, coords)| make_point(&table.columns[index].label, coords, true)),
            )
            .collect::<Vec<_>>();
        let (patterns, sections) = points.split_at_mut(row_count);
        place_labels(sections);
        place_labels(patterns);
        Ok(Self {
            axis_x: format!("{:.1}", fit.inertia_share[0] * 100.0),
            axis_y: format!("{:.1}", fit.inertia_share[1] * 100.0),
            points,
            empty_rows,
            empty_columns,
        })
    }
}

fn place_labels(points: &mut [PlotPoint]) {
    let mut order = points.iter_mut().collect::<Vec<_>>();
    let radius = |p: &PlotPoint| (p.x - 340.).hypot(p.y - 185.);
    order.sort_by(|a, b| radius(b).total_cmp(&radius(a)));
    order.truncate(12);
    order.sort_by(|a, b| a.y.total_cmp(&b.y));
    const LINE_HEIGHT: f64 = 17.0;
    let mut next_y = 30.0;
    for point in &mut order {
        let y = point.y.max(next_y);
        point.caption = Some(PlotLabel {
            text: super::section_dendrogram::truncate_to(&point.label, 144),
            y,
        });
        next_y = y + LINE_HEIGHT;
    }
    let mut previous_y = 340.0;
    for caption in order
        .into_iter()
        .rev()
        .filter_map(|point| point.caption.as_mut())
    {
        caption.y = caption.y.min(previous_y);
        previous_y = caption.y - LINE_HEIGHT;
    }
}

fn fit(counts: &[Vec<u64>]) -> Result<Fit, NoPlot> {
    let width = counts.first().map_or(0, Vec::len);
    let mut row_totals = Vec::new();
    let mut column_totals = vec![0.0; width];
    for (index, row) in counts.iter().enumerate() {
        let mut total = 0.0;
        for (cell, column) in row.iter().zip(&mut column_totals) {
            total += *cell as f64;
            *column += *cell as f64;
        }
        if total > 0.0 {
            row_totals.push((index, total));
        }
    }
    let columns = column_totals
        .into_iter()
        .enumerate()
        .filter(|(_, total)| *total > 0.0)
        .collect::<Vec<_>>();
    if row_totals.len() < 3 || columns.len() < 3 {
        return Err(NoPlot::EmptyMargins);
    }
    let total = row_totals.iter().map(|(_, total)| total).sum::<f64>();

    // The column Gram matrix of the standardized residuals has the squared
    // singular values (principal inertias). Its order is bounded by the section limit.
    let residuals = row_totals
        .iter()
        .map(|&(i, row_total)| {
            columns
                .iter()
                .map(|&(j, column_total)| {
                    let expected = row_total * column_total / total;
                    (counts[i][j] as f64 - expected) / (row_total * column_total).sqrt()
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let width = columns.len();
    let mut gram = vec![vec![0.0; width]; width];
    for row in &residuals {
        for (i, &left) in row.iter().enumerate() {
            for (entry, &right) in gram[i].iter_mut().zip(row) {
                *entry += left * right;
            }
        }
    }
    let inertia = (0..width).map(|i| gram[i][i]).sum::<f64>();
    if inertia <= f64::EPSILON.powi(2) * (counts.len() * width) as f64 {
        return Err(NoPlot::InsufficientRank);
    }
    let axes = jacobi_axes(&mut gram, inertia * 1e-14).ok_or(NoPlot::NonConvergent)?;
    let mut order = (0..width).collect::<Vec<_>>();
    order.sort_by(|&left, &right| gram[right][right].total_cmp(&gram[left][left]));
    let [horizontal, vertical] = [order[0], order[1]];
    if gram[vertical][vertical] <= inertia * 1e-12 {
        return Err(NoPlot::InsufficientRank);
    }
    let dimensions = [horizontal, vertical];
    let rows = row_totals
        .into_iter()
        .zip(residuals)
        .map(|((index, row_total), row)| {
            let mass = (row_total / total).sqrt();
            let coordinates = dimensions.map(|axis| {
                let projection = row
                    .iter()
                    .zip(&axes)
                    .map(|(value, vector)| value * vector[axis])
                    .sum::<f64>();
                projection / mass
            });
            (index, coordinates)
        })
        .collect();
    let columns = columns
        .into_iter()
        .zip(axes)
        .map(|((index, column_total), vector)| {
            let mass = (column_total / total).sqrt();
            let coordinates = dimensions.map(|axis| vector[axis] * gram[axis][axis].sqrt() / mass);
            (index, coordinates)
        })
        .collect();
    Ok(Fit {
        inertia_share: dimensions.map(|axis| gram[axis][axis] / inertia),
        rows,
        columns,
    })
}

fn jacobi_axes(matrix: &mut [Vec<f64>], tolerance: f64) -> Option<Vec<Vec<f64>>> {
    let width = matrix.len();
    let mut axes = vec![vec![0.0; width]; width];
    for (i, row) in axes.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for _ in 0..32 {
        let mut rotated = false;
        for i in 0..width {
            for j in i + 1..width {
                let off_diagonal = matrix[i][j];
                if off_diagonal.abs() <= tolerance {
                    continue;
                }
                rotated = true;
                let difference = (matrix[j][j] - matrix[i][i]) / (2.0 * off_diagonal);
                let tangent = difference.signum() / (difference.abs() + difference.hypot(1.0));
                let cosine = 1.0 / tangent.hypot(1.0);
                let sine = tangent * cosine;
                matrix[i][i] -= tangent * off_diagonal;
                matrix[j][j] += tangent * off_diagonal;
                matrix[i][j] = 0.0;
                matrix[j][i] = 0.0;
                for (k, vector) in axes.iter_mut().enumerate() {
                    if k != i && k != j {
                        let (left, right) = (matrix[k][i], matrix[k][j]);
                        let (left, right) =
                            (cosine * left - sine * right, sine * left + cosine * right);
                        matrix[k][i] = left;
                        matrix[i][k] = left;
                        matrix[k][j] = right;
                        matrix[j][k] = right;
                    }
                    let (left, right) = (vector[i], vector[j]);
                    vector[i] = cosine * left - sine * right;
                    vector[j] = sine * left + cosine * right;
                }
            }
        }
        if !rotated {
            return Some(axes);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crowded_maps_label_outer_points_without_moving_or_hiding_the_rest() {
        let mut points = (0..24)
            .map(|i| PlotPoint {
                label: i.to_string(),
                x: 340. + f64::from(i),
                y: 185.,
                section: false,
                coordinate_x: String::new(),
                coordinate_y: String::new(),
                caption: None,
            })
            .collect::<Vec<_>>();
        place_labels(&mut points);
        assert_eq!(points.iter().filter(|p| p.caption.is_some()).count(), 12);
        assert!(points[23].caption.is_some());
        assert!(points[0].caption.is_none());
    }
    #[test]
    fn unequal_margins_match_direct_svd_up_to_a_shared_axis_sign() {
        // NumPy SVD of (P - r cᵀ) / sqrt(r cᵀ), with principal scaling on both sides.
        let result = fit(&[
            vec![20, 4, 6, 2],
            vec![2, 15, 2, 1],
            vec![5, 2, 12, 7],
            vec![4, 7, 8, 19],
            vec![3, 0, 2, 8],
        ])
        .unwrap();
        let expected = [
            [0.089020181184, 0.836179706434],
            [-1.288072915774, -0.148308367823],
            [0.331895592216, -0.05656278452],
            [0.166689224212, -0.469429764338],
            [0.611487430763, -0.344816908234],
            [0.173002139990, 0.771600342913],
            [-1.069699861101, -0.161376419979],
            [0.262043354448, -0.026657643438],
            [0.438060073452, -0.565301151257],
        ];
        assert_eq!((result.rows.len(), result.columns.len()), (5, 4));
        for (axis, share) in [0.506284319795, 0.393554304740].into_iter().enumerate() {
            assert!((result.inertia_share[axis] - share).abs() < 1e-10);
            let sign = result.rows[0].1[axis].signum();
            for ((_, point), reference) in result.rows.iter().chain(&result.columns).zip(expected) {
                assert!((sign * point[axis] - reference[axis]).abs() < 1e-10);
            }
        }
    }

    #[test]
    fn correspondence_inertia_and_coordinates_for_known_margins() {
        let counts = vec![
            vec![9, 1, 2, 0],
            vec![1, 9, 2, 0],
            vec![2, 2, 8, 0],
            vec![0, 0, 0, 0],
        ];
        let fit = fit(&counts).unwrap();
        assert_eq!(fit.rows.len(), 3);
        assert_eq!(fit.columns.len(), 3);
        let close = |actual: f64, expected: f64| {
            assert!((actual - expected).abs() < 1e-10, "{actual} vs {expected}");
        };
        close(fit.inertia_share[0], 0.64);
        close(fit.inertia_share[1], 0.36);
        for points in [&fit.rows, &fit.columns] {
            close(
                (points[0].1[0] - points[1].1[0]).abs(),
                (8.0f64 / 3.0).sqrt(),
            );
            close((points[0].1[1] - points[1].1[1]).abs(), 0.0);
            close(points[2].1[0].abs(), 0.0);
            close(points[2].1[1].abs(), 0.5f64.sqrt());
        }
    }

    #[test]
    fn correspondence_distinguishes_empty_margins_from_rank_one() {
        assert_eq!(
            fit(&[vec![4, 1, 0], vec![1, 4, 0], vec![2, 2, 0]]).unwrap_err(),
            NoPlot::EmptyMargins,
        );
        assert_eq!(
            fit(&[vec![4, 1, 1], vec![2, 2, 2], vec![2, 5, 5]]).unwrap_err(),
            NoPlot::InsufficientRank,
        );
        assert_eq!(
            fit(&[vec![4, 2, 8], vec![2, 1, 4], vec![6, 3, 12]]).unwrap_err(),
            NoPlot::InsufficientRank,
        );
    }
}
