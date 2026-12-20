use super::{PatternDescriptor, ResultIndex, ResultIndexError, database, occurrence};
use crate::section_dendrogram::{DensityOptions, cosine_distance};
use futures::TryStreamExt;
use ndarray::Array2;
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};

const SAMPLE: usize = 128;
const FEATURES: usize = 256;
const REPEATS: usize = 30;

#[derive(Default)]
struct Mean {
    sum: f64,
    n: usize,
}
impl Mean {
    fn label(&self) -> String {
        display(self.value())
    }
    fn value(&self) -> Option<f64> {
        (self.n > 0).then(|| self.sum / self.n as f64)
    }
}

struct Work {
    id: i64,
    tokens: i64,
    rates: Vec<f64>,
    means: BTreeMap<String, Mean>,
}

struct Dispersion {
    name: String,
    reach: usize,
    hits: u64,
    dp: String,
}

struct Data {
    documents: usize,
    eligible: usize,
    works: Vec<Work>,
    dispersion: Vec<Dispersion>,
}

impl ResultIndex {
    async fn style_data(
        &self,
        patterns: &[PatternDescriptor],
        measures: bool,
        seed: u64,
        include_zero: bool,
    ) -> Result<Data, ResultIndexError> {
        let mut rng = fastrand::Rng::with_seed(seed);
        let mut works = Vec::new();
        let mut documents = 0;
        let mut tokens = 0.;
        let mut eligible = 0;
        let mut lengths = sqlx::query_as::<_, (i64, i64,bool)>(
            "SELECT document,tokens,document IN (SELECT document FROM documents) FROM lengths WHERE tokens>0 ORDER BY document",
        )
        .fetch(&self.pool);
        while let Some((id, len, matched)) = lengths.try_next().await.map_err(database)? {
            documents += 1;
            tokens += len as f64;
            if !include_zero && !matched {
                continue;
            }
            eligible += 1;
            let slot = if eligible <= SAMPLE {
                eligible - 1
            } else {
                rng.usize(..eligible)
            };
            if slot < SAMPLE {
                let work = Work {
                    id,
                    tokens: len,
                    rates: vec![0.; patterns.len()],
                    means: BTreeMap::new(),
                };
                if slot == works.len() {
                    works.push(work)
                } else {
                    works[slot] = work
                }
            }
        }
        drop(lengths);
        works.sort_by_key(|w| w.id);
        let mut stats = vec![(0, 0., 0u64); patterns.len()];
        let mut counts=sqlx::query(
            "SELECT document,tokens,pattern,matches FROM documents JOIN lengths USING(document) WHERE tokens>0"
        ).fetch(&self.pool);
        while let Some(row) = counts.try_next().await.map_err(database)? {
            let id = row.get::<i64, _>(0);
            let len = row.get::<i64, _>(1) as f64;
            let p = row.get::<i64, _>(2) as usize;
            let hits = row.get::<i64, _>(3) as u64;
            let (reach, dp, total) = &mut stats[p];
            *reach += 1;
            *total += hits;
            // The positive deviations sum to half the L1 distance. Zero-hit works
            // enter through the token denominator without a dense document matrix.
            *dp += (hits as f64 / patterns[p].exact_total as f64 - len / tokens).max(0.);
            if let Ok(i) = works.binary_search_by_key(&id, |w| w.id) {
                works[i].rates[p] = 1000. * hits as f64 / len;
            }
        }
        drop(counts);
        let mut dispersion = Vec::new();
        for (pattern, (reach, dp, hits)) in patterns.iter().zip(stats) {
            if hits != pattern.exact_total {
                return Err(ResultIndexError::Storage(
                    "Incomplete document lengths".into(),
                ));
            }
            if hits > 0 {
                dispersion.push(Dispersion {
                    name: pattern.name.clone(),
                    reach,
                    hits,
                    dp: format!("{dp:.4}"),
                });
            }
        }
        if measures && !works.is_empty() {
            let mut query = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT payload, source FROM occurrences WHERE document IN (",
            );
            let mut ids = query.separated(",");
            for w in &works {
                ids.push_bind(w.id);
            }
            query.push(") ORDER BY sequence");
            let mut rows = query.build().fetch(&self.pool);
            let mut keys = BTreeSet::new();
            while let Some(row) = rows.try_next().await.map_err(database)? {
                let hit = occurrence(row)?;
                let slot = works
                    .binary_search_by_key(&(hit.document_ordinal as i64), |w| w.id)
                    .expect("selected document");
                let work = &mut works[slot];
                let pattern = &patterns[hit.reference.pattern_key.index()].name;
                for binding in &hit.reference.graph_bindings {
                    if let lingrep_core::fsm::GraphBinding::Measure { name, value } = binding {
                        let key = format!("{pattern}.${name}");
                        keys.insert(key.clone());
                        if keys.len() > FEATURES {
                            return Err(ResultIndexError::Storage("Too many measures".into()));
                        }
                        let mean = work.means.entry(key).or_default();
                        if let Some(v) = value.number() {
                            mean.sum += v;
                            mean.n += 1;
                        }
                    }
                }
            }
        }
        Ok(Data {
            documents,
            eligible,
            works,
            dispersion,
        })
    }
}

fn delta(x: &[Vec<f64>], rows: &[usize], features: &[usize]) -> Option<(Array2<f64>, usize)> {
    let n = rows.len();
    if n < 2 {
        return None;
    }
    let mut standardized = vec![Vec::new(); n];
    for &j in features {
        let mean = rows.iter().map(|&i| x[i][j]).sum::<f64>() / n as f64;
        let sd =
            (rows.iter().map(|&i| (x[i][j] - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt();
        if rows.iter().all(|&i| x[i][j] == x[rows[0]][j]) || sd == 0. {
            continue;
        }
        for (out, &i) in standardized.iter_mut().zip(rows) {
            out.push((x[i][j] - mean) / sd);
        }
    }
    let used = standardized[0].len();
    if used < 2
        || standardized
            .iter()
            .any(|r| r.iter().all(|v| v.abs() < 1e-14))
    {
        return None;
    }
    let d = Array2::from_shape_fn((n, n), |(i, j)| {
        if i == j {
            0.
        } else {
            cosine_distance(&standardized[i], &standardized[j])
        }
    });
    Some((d, used))
}

fn recovery(original: &[i32], label: i32, rows: &[usize], labels: &[i32]) -> Option<f64> {
    let size = rows.iter().filter(|&&i| original[i] == label).count();
    if size == 0 {
        return None;
    }
    let mut groups = BTreeMap::new();
    for (&i, &candidate) in rows.iter().zip(labels) {
        if candidate < 0 {
            continue;
        }
        let (intersection, union) = groups.entry(candidate).or_insert((0, size));
        if original[i] == label {
            *intersection += 1
        } else {
            *union += 1
        }
    }
    Some(
        groups
            .values()
            .map(|&(a, b)| a as f64 / b as f64)
            .fold(0., f64::max),
    )
}

struct Stability {
    persistence: String,
    cluster: i32,
    size: usize,
    works: Mean,
    features: Mean,
}
struct Neighbor {
    id: i64,
    name: String,
    tokens: i64,
    cluster: i32,
    nearest: String,
    distance: String,
    values: Vec<String>,
}
struct Feature {
    name: String,
    observed: usize,
    mean: String,
}

#[derive(askama::Template)]
#[template(path = "fragments/stylometry.html")]
pub(crate) struct Report {
    hierarchy: String,
    documents: usize,
    eligible: usize,
    sampled: usize,
    missing_measures: bool,
    dispersion: Vec<Dispersion>,
    measures: Vec<Feature>,
    used: usize,
    complete: usize,
    neighbors: Vec<Neighbor>,
    stability: Vec<Stability>,
    names: Vec<String>,
    repeats: usize,
}

fn display(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v:.4}"))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Features {
    Rates,
    Measures,
    Both,
}

impl Data {
    fn analyze(
        self,
        names: Vec<String>,
        titles: BTreeMap<i64, String>,
        mode: Features,
        options: DensityOptions,
        seed: u64,
    ) -> Result<Report, hdbscan_rs::HdbscanError> {
        let keys = self
            .works
            .iter()
            .flat_map(|w| w.means.keys())
            .collect::<BTreeSet<_>>();
        let mut measures = Vec::new();
        for name in &keys {
            let mut mean = Mean::default();
            for v in self
                .works
                .iter()
                .filter_map(|w| w.means.get(*name)?.value())
            {
                mean.n += 1;
                mean.sum += v;
            }
            measures.push(Feature {
                name: (*name).clone(),
                observed: mean.n,
                mean: display(mean.value()),
            });
        }
        let mut cols = if matches!(mode, Features::Measures) {
            Vec::new()
        } else {
            names
        };
        cols.extend(keys.iter().map(|s| (*s).clone()));
        let mut docs = Vec::new();
        let mut x = Vec::new();
        for work in &self.works {
            let Some(values) = keys
                .iter()
                .map(|k| work.means.get(*k)?.value())
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let mut row = if matches!(mode, Features::Measures) {
                Vec::new()
            } else {
                work.rates.clone()
            };
            row.extend(values);
            docs.push(work);
            x.push(row);
        }
        let mut out = Report {
            hierarchy: String::new(),
            documents: self.documents,
            eligible: self.eligible,
            missing_measures: !matches!(mode, Features::Rates) && keys.is_empty(),
            sampled: self.works.len(),
            dispersion: self.dispersion,
            measures,
            used: 0,
            complete: x.len(),
            neighbors: Vec::new(),
            stability: Vec::new(),
            names: cols,
            repeats: REPEATS,
        };
        if out.missing_measures {
            return Ok(out);
        }
        let mut rows = (0..x.len()).collect::<Vec<_>>();
        let mut features = (0..out.names.len())
            .filter(|&j| rows.iter().any(|&i| x[i][j] != x[0][j]))
            .collect::<Vec<_>>();
        let Some((d, used)) = delta(&x, &rows, &features) else {
            return Ok(out);
        };
        out.used = used;
        let title = |i: usize| {
            titles
                .get(&docs[i].id)
                .cloned()
                .unwrap_or_else(|| format!("#{}", docs[i].id))
        };
        let mut persistence = Vec::new();
        let labels = if rows.len() >= 2 * options.size && rows.len() >= options.samples {
            let fit = options.fit(&d)?;
            out.hierarchy =
                fit.hierarchy(rows.iter().copied().map(title).collect(), &out.names, &x);
            persistence = fit.persistence;
            fit.labels
        } else {
            vec![-1; rows.len()]
        };
        for &i in &rows {
            let nearest = rows
                .iter()
                .copied()
                .filter(|&j| j != i)
                .min_by(|&a, &b| d[[i, a]].total_cmp(&d[[i, b]]))
                .expect("delta requires two works");
            out.neighbors.push(Neighbor {
                id: docs[i].id,
                name: title(i),
                tokens: docs[i].tokens,
                cluster: labels[i] + 1,
                nearest: title(nearest),
                distance: format!("{:.4}", d[[i, nearest]]),
                values: x[i].iter().map(|v| display(Some(*v))).collect(),
            });
        }
        out.neighbors.sort_by_key(|w| (w.cluster == 0, w.cluster));
        for &label in labels.iter().filter(|&&l| l >= 0).collect::<BTreeSet<_>>() {
            out.stability.push(Stability {
                persistence: format!("{:.4}", persistence[out.stability.len()]),
                cluster: label + 1,
                size: labels.iter().filter(|&&l| l == label).count(),
                works: Mean::default(),
                features: Mean::default(),
            });
        }
        if out.stability.is_empty() {
            return Ok(out);
        }
        let mut rng = fastrand::Rng::with_seed(seed);
        for vary_works in [true, false] {
            for _ in 0..REPEATS {
                let set = if vary_works { &mut rows } else { &mut features };
                if set.len() <= 2 {
                    break;
                }
                rng.shuffle(set);
                let keep = (set.len() * 4 / 5).max(2);
                set[..keep].sort_unstable();
                let r = if vary_works { &rows[..keep] } else { &rows[..] };
                let f = if vary_works {
                    &features[..]
                } else {
                    &features[..keep]
                };
                if r.len() < 2 * options.size || r.len() < options.samples {
                    continue;
                }
                let Some((dist, _)) = delta(&x, r, f) else {
                    continue;
                };
                let fit = options.fit(&dist)?.labels;
                for s in &mut out.stability {
                    if let Some(value) = recovery(&labels, s.cluster - 1, r, &fit) {
                        let score = if vary_works {
                            &mut s.works
                        } else {
                            &mut s.features
                        };
                        score.sum += value;
                        score.n += 1;
                    }
                }
            }
            rows.sort_unstable();
        }
        Ok(out)
    }
}
#[derive(serde::Deserialize)]
pub(crate) struct Settings {
    mode: Features,
    seed: u32,
    size: usize,
    samples: usize,
    #[serde(default)]
    include_zero: bool,
    #[serde(default)]
    leaf: bool,
}

impl ResultIndex {
    pub(crate) async fn stylometry(
        &self,
        snapshot: &crate::snapshot::CompletedSnapshot,
        artifact: std::sync::Arc<lingrep_corpus::CorpusArtifact>,
        settings: Settings,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<String, String> {
        use askama::Template;
        let Settings {
            mode,
            size,
            samples,
            include_zero,
            leaf,
            seed,
        } = settings;
        if !(2..=SAMPLE / 2).contains(&size)
            || !(1..=SAMPLE).contains(&samples)
            || snapshot.patterns.len() > 1024
        {
            return Err("Invalid limits".into());
        }
        let seed = u64::from(seed);
        let names = snapshot.patterns.iter().map(|p| p.name.clone()).collect();
        let data = self
            .style_data(
                &snapshot.patterns,
                !matches!(mode, Features::Rates),
                seed,
                include_zero,
            )
            .await
            .map_err(|e| e.to_string())?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut titles = BTreeMap::new();
            for doc in artifact.documents() {
                let doc = doc.map_err(|e| e.to_string())?;
                let id = doc.ordinal as i64;
                if data.works.binary_search_by_key(&id, |w| w.id).is_ok() {
                    let name = crate::document_label::basename(&doc.logical_name);
                    titles.insert(
                        id,
                        format!(
                            "{} · #{}",
                            crate::document_label::document_title(String::new(), &name),
                            id
                        ),
                    );
                }
            }
            data.analyze(
                names,
                titles,
                mode,
                DensityOptions {
                    size,
                    samples,
                    leaf,
                },
                seed,
            )
            .map_err(|e| e.to_string())?
            .render()
            .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{reference, test_budget};
    use super::*;

    #[tokio::test]
    async fn dispersion_includes_trailing_misses_and_measure_means_preserve_missingness() {
        let index = tokio::task::spawn_blocking(|| {
            let mut writer =
                super::super::ResultIndexWriter::new(std::sync::Arc::from([]), &test_budget())
                    .unwrap();
            writer.append(0, &reference(0, 0)).unwrap();
            writer.append(0, &reference(0, 0)).unwrap();
            writer.record_length(0, 10).unwrap();
            writer.flush().unwrap();
            writer.record_length(2, 30).unwrap();
            writer.finish().unwrap()
        })
        .await
        .unwrap();
        let data = index
            .style_data(&[crate::snapshot::authored(0, "probe", 2)], true, 42, true)
            .await
            .unwrap();
        assert_eq!(data.documents, 2);
        assert_eq!(data.dispersion[0].dp, "0.7500");
        assert_eq!(data.dispersion[0].reach, 1);
        assert_eq!(data.works[0].rates, [200.0]);
        assert_eq!(data.works[1].rates, [0.0]);
        assert_eq!(data.works[0].means["probe.$mean_depth"].value(), Some(1.5));
        assert!(data.works[1].means.is_empty());
        let matching = index
            .style_data(&[crate::snapshot::authored(0, "probe", 2)], true, 42, false)
            .await
            .unwrap();
        assert_eq!(matching.works.len(), 1);
        assert_eq!(matching.dispersion[0].dp, data.dispersion[0].dp);
    }

    #[test]
    fn cosine_delta_matches_numpy_and_drops_constant_features() {
        let x = vec![
            vec![1., 5., 0., 7.],
            vec![2., 4., 1., 7.],
            vec![3., 0., 1., 7.],
            vec![5., 1., 3., 7.],
        ];
        let (d, n) = delta(&x, &[0, 1, 2, 3], &[0, 1, 2, 3]).unwrap();
        assert_eq!(n, 3);
        for (i, row) in [
            [0.0, 0.06873308, 1.55219320, 1.94960238],
            [0.06873308, 0., 1.80219879, 1.78250947],
            [1.55219320, 1.80219879, 0., 0.73418820],
            [1.94960238, 1.78250947, 0.73418820, 0.],
        ]
        .iter()
        .enumerate()
        {
            for (j, v) in row.iter().enumerate() {
                assert!((d[[i, j]] - v).abs() < 1e-7);
            }
        }
        assert!(delta(&x, &[0, 1], &[3]).is_none());
    }

    #[test]
    fn both_resampling_axes_recover_two_separated_groups() {
        let works = (0..20)
            .map(|id| {
                let side = if id < 10 { 5. } else { 95. };
                let offset = (id % 10) as f64 / 10.;
                Work {
                    id,
                    tokens: 1000,
                    means: BTreeMap::new(),
                    rates: vec![
                        side + offset,
                        100. - side + offset,
                        side - offset,
                        100. - side - offset,
                    ],
                }
            })
            .collect();
        let report = Data {
            documents: 20,
            eligible: 20,
            works,
            dispersion: Vec::new(),
        }
        .analyze(
            ["a", "b", "c", "d"].map(String::from).to_vec(),
            BTreeMap::new(),
            Features::Rates,
            DensityOptions {
                leaf: false,
                size: 6,
                samples: 2,
            },
            42,
        )
        .unwrap();
        let hierarchy: serde_json::Value = serde_json::from_str(&report.hierarchy).unwrap();
        assert_eq!(
            hierarchy["names"][0],
            report.neighbors.iter().find(|w| w.id == 0).unwrap().name
        );
        assert_eq!(report.stability.len(), 2);
        for group in report.stability {
            assert_eq!(group.size, 10);
            for score in [group.works, group.features] {
                assert_eq!(score.n, REPEATS);
                assert_eq!(score.value(), Some(1.0));
            }
        }
    }

    #[test]
    fn cluster_recovery_ignores_label_numbers_missing_works_and_noise_groups() {
        let original = [0, 0, 0, 1, 1, -1];
        assert_eq!(
            recovery(&original, 0, &[0, 2, 3, 4, 5], &[4, 4, 4, 3, -1]),
            Some(2. / 3.)
        );
        assert_eq!(recovery(&original, 0, &[1, 2, 3], &[-1, -1, 0]), Some(0.));
        assert_eq!(recovery(&original, 0, &[3, 4, 5], &[0, 0, 0]), None);
    }
}
