use std::collections::{BTreeMap, HashMap};
use std::io::{Seek, SeekFrom};

use rayon::prelude::*;

use super::{
    BITMAPS, BitmapReference, Component, ComponentWriter, DEFAULT_MAX_LIST_BYTES, File, InputList,
    MANIFEST, MAX_LIST_ROW_BYTES, MiningError, PATTERNS, Path, PathBuf, SCHEMA as MINING_SCHEMA,
    StagingDirectory, check_cancelled, included_units_digest, io, read_input_list, write_json_line,
};
use lingrep_core::execution::CancellationFlag;
use roaring::RoaringBitmap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read};

mod pearson;

pub const SCHEMA: &str = "lingrep.mine-significance/v1";
const OBSERVED: &str = "observed.jsonl";
const PERMUTATIONS: &str = "permutations.jsonl";
const MAX_ASSIGNMENT_BYTES: usize = 512 * 1024 * 1024;
const MAX_PERMUTATIONS: usize = 10_000;
const MAX_LABELS: usize = 64;
const MAX_BITMAP_BYTES: u64 = 4 * 1024 * 1024;
const BATCH_BYTES: u64 = 8 * 1024 * 1024;
const BATCH_ROWS: usize = 256;
const MAXIMA_SCRATCH_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
pub enum Statistic {
    NormalZ,
    PearsonIii { testability_cut: Option<f64> },
}

pub struct SignificanceRequest<'a> {
    pub bundle: &'a Path,
    pub unit_labels: &'a Path,
    pub destination: &'a Path,
    pub permutations: usize,
    pub seed: u64,
    pub alpha: f64,
    pub statistic: Statistic,
}

#[derive(Serialize, JsonSchema)]
pub struct SignificanceManifest {
    schema: &'static str,
    #[serde(rename = "type")]
    kind: ManifestKind,
    mining_manifest_blake3: String,
    candidate_selection_identity: String,
    unit_labels: InputList,
    labels: Vec<String>,
    units: usize,
    patterns: u64,
    permutations: usize,
    seed: u64,
    alpha: f64,
    statistic: &'static str,
    randomization: &'static str,
    critical_by_label: Vec<Option<f64>>,
    critical_overall: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    testability_cut: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    testable_by_label: Option<Vec<u64>>,
    components: BTreeMap<&'static str, Component>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ManifestKind {
    Bundle,
}

pub struct StagedSignificance {
    staging: StagingDirectory,
    destination: PathBuf,
    manifest: SignificanceManifest,
}

impl StagedSignificance {
    pub fn publish(mut self) -> Result<SignificanceManifest, MiningError> {
        self.staging.publish(&self.destination)?;
        Ok(self.manifest)
    }

    #[must_use]
    pub fn pattern_count(&self) -> u64 {
        self.manifest.patterns
    }
}

#[derive(Deserialize)]
struct MineManifest {
    schema: String,
    #[serde(rename = "type")]
    kind: String,
    data: MineData,
}

#[derive(Deserialize)]
struct MineData {
    selection_identity: String,
    unit_count: u32,
    included_units: Option<InputList>,
    patterns: u64,
    components: BTreeMap<String, Component>,
}

#[derive(Deserialize)]
struct LabelsHeader {
    selection_identity: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitLabel {
    unit: u32,
    label: String,
    stratum: String,
}

#[derive(Deserialize)]
struct PatternSupport {
    support: u64,
    bitmap: BitmapReference,
}

struct Stratum {
    positions: Vec<usize>,
    label_counts: Vec<(usize, u32)>,
}

struct Units {
    names: Vec<String>,
    labels: Vec<u16>,
    strata: Vec<Stratum>,
    ordinals: Vec<u32>,
    stratum_by_position: Vec<usize>,
    full: bool,
}

impl Units {
    fn read(
        path: &Path,
        mine: &MineData,
        cancellation: &CancellationFlag,
    ) -> Result<(Self, InputList), MiningError> {
        let mut labels = Vec::new();
        let mut ordinals = Vec::new();
        let mut names = Vec::new();
        let mut labels_by_name = HashMap::new();
        let mut strata_by_name = HashMap::new();
        let mut strata = Vec::<Vec<usize>>::new();
        let mut stratum_by_position = Vec::new();
        let mut list = read_input_list(
            path,
            Some(DEFAULT_MAX_LIST_BYTES),
            cancellation,
            |line, bytes| {
                if line == 0 {
                    let header: LabelsHeader = serde_json::from_slice(bytes)?;
                    if header.selection_identity != mine.selection_identity {
                        return Err(io::Error::other(
                            "selection identity differs from the mining bundle",
                        ));
                    }
                    return Ok(());
                }
                let row: UnitLabel = serde_json::from_slice(bytes)?;
                if row.unit >= mine.unit_count
                    || ordinals.last().is_some_and(|&unit| row.unit <= unit)
                {
                    return Err(io::Error::other(
                        "unit ordinals must be in range and strictly increasing",
                    ));
                }
                if row.label.is_empty() || row.stratum.is_empty() {
                    return Err(io::Error::other("label and stratum must be nonempty"));
                }
                let label = *labels_by_name.entry(row.label.clone()).or_insert_with(|| {
                    names.push(row.label);
                    names.len() - 1
                });
                if names.len() > MAX_LABELS {
                    return Err(io::Error::other("at most 64 distinct labels are supported"));
                }
                let stratum = *strata_by_name.entry(row.stratum).or_insert_with(|| {
                    strata.push(Vec::new());
                    strata.len() - 1
                });
                strata[stratum].push(labels.len());
                labels.push(label as u16);
                stratum_by_position.push(stratum);
                ordinals.push(row.unit);
                Ok(())
            },
        )?;
        if names.len() < 2 {
            return Err(argument(
                "unit labels must contain at least two distinct labels",
            ));
        }
        list.count -= 1;
        let full = mine.included_units.is_none();
        if let Some(included) = &mine.included_units {
            let selected = RoaringBitmap::from_sorted_iter(ordinals.iter().copied())
                .map_err(|error| io::Error::other(error.to_string()))?;
            let observed = included_units_digest(&selected);
            if observed.count != included.count || observed.digest != included.digest {
                return Err(argument(
                    "unit labels must cover exactly the included units",
                ));
            }
        } else if list.count != u64::from(mine.unit_count) {
            return Err(argument("unit labels must cover all units in the bundle"));
        }
        let strata = strata
            .into_iter()
            .map(|positions| {
                let mut counts = BTreeMap::new();
                for &position in &positions {
                    *counts.entry(usize::from(labels[position])).or_insert(0) += 1;
                }
                Stratum {
                    positions,
                    label_counts: counts.into_iter().collect(),
                }
            })
            .collect();
        Ok((
            Self {
                names,
                labels,
                strata,
                ordinals,
                stratum_by_position,
                full,
            },
            list,
        ))
    }

    fn position(&self, unit: u32) -> Option<usize> {
        if self.full {
            let position = unit as usize;
            (position < self.labels.len()).then_some(position)
        } else {
            self.ordinals.binary_search(&unit).ok()
        }
    }

    fn permute(&self, random: &mut SplitMix64) -> Vec<u16> {
        let mut labels = self.labels.clone();
        for stratum in &self.strata {
            for index in (1..stratum.positions.len()).rev() {
                let target = random.below(index + 1);
                labels.swap(stratum.positions[index], stratum.positions[target]);
            }
        }
        labels
    }
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let value = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        let value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
        value ^ (value >> 31)
    }

    fn below(&mut self, upper: usize) -> usize {
        let upper = upper as u64;
        let rejection = upper.wrapping_neg() % upper;
        loop {
            let draw = self.next();
            if draw >= rejection {
                return (draw % upper) as usize;
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Moments {
    mean: f64,
    variance: f64,
    third: f64,
    maximum_count: u32,
}

impl Moments {
    fn add(&mut self, units: usize, support: u32, label_count: u32, with_skewness: bool) {
        let units = units as f64;
        let present = f64::from(support);
        let fraction = f64::from(label_count) / units;
        self.mean += present * fraction;
        if units > 1.0 {
            self.variance +=
                present * fraction * (1.0 - fraction) * ((units - present) / (units - 1.0));
        }
        if with_skewness && units > 2.0 {
            let label_count = f64::from(label_count);
            let weight = label_count * (units - label_count) * (units - 2.0 * label_count)
                / (units.powi(3) * (units - 1.0) * (units - 2.0));
            self.third += present * (units - present) * (units - 2.0 * present) * weight;
        }
        self.maximum_count += support.min(label_count);
    }

    fn score(self, count: u32) -> Option<f64> {
        (self.variance > 0.0).then(|| (f64::from(count) - self.mean) / self.variance.sqrt())
    }
}

#[derive(Serialize)]
struct ObservedScore {
    present: u32,
    z: Option<f64>,
    p: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    score: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maximum_score: Option<f64>,
}

#[derive(Serialize)]
struct Observed {
    pattern_id: u64,
    scores: Vec<ObservedScore>,
}

#[derive(Serialize)]
struct Permutation {
    permutation: usize,
    by_label: Vec<Option<f64>>,
    overall: Option<f64>,
}

struct Candidate {
    id: u64,
    positions: Vec<usize>,
}

type Maxima = Vec<Vec<f64>>;

struct Scorer<'a> {
    units: &'a Units,
    assignments: &'a [Vec<u16>],
    floors: &'a [f64],
}

impl Scorer<'_> {
    fn observe(&self, candidate: &Candidate, with_skewness: bool) -> (Vec<u32>, Vec<Moments>) {
        let width = self.units.names.len();
        let mut observed_counts = vec![0u32; width];
        let mut support_by_stratum = BTreeMap::<usize, u32>::new();
        for &position in &candidate.positions {
            observed_counts[usize::from(self.units.labels[position])] += 1;
            *support_by_stratum
                .entry(self.units.stratum_by_position[position])
                .or_default() += 1;
        }
        let mut moments = vec![Moments::default(); width];
        for (stratum, support) in support_by_stratum {
            let stratum = &self.units.strata[stratum];
            for &(label, count) in &stratum.label_counts {
                moments[label].add(stratum.positions.len(), support, count, with_skewness);
            }
        }
        (observed_counts, moments)
    }

    fn score(
        &self,
        candidate: &Candidate,
        maxima: &mut Maxima,
        cancellation: &CancellationFlag,
    ) -> io::Result<Observed> {
        let width = self.units.names.len();
        let (observed_counts, moments) = self.observe(candidate, false);
        let active: Vec<_> = moments
            .iter()
            .enumerate()
            .filter_map(|(label, &m)| {
                let bound = m.score(m.maximum_count)?;
                (bound > self.floors[label]).then_some((label, bound))
            })
            .collect();
        if !active.is_empty() {
            let mut counts = vec![0u32; width];
            for (permutation, labels) in self.assignments.iter().enumerate() {
                if permutation.is_multiple_of(32) {
                    check_cancelled(cancellation)?;
                }
                if active
                    .iter()
                    .all(|&(label, bound)| bound <= maxima[label][permutation])
                {
                    continue;
                }
                counts.fill(0);
                for &position in &candidate.positions {
                    counts[usize::from(labels[position])] += 1;
                }
                for &(label, _) in &active {
                    if let Some(z) = moments[label].score(counts[label]) {
                        maxima[label][permutation] = maxima[label][permutation].max(z);
                    }
                }
            }
        }
        let scores = observed_counts
            .into_iter()
            .zip(moments)
            .map(|(present, moment)| {
                let z = moment.score(present);
                let p = z.map_or(1.0, |z| 0.5 * libm::erfc(z / std::f64::consts::SQRT_2));
                ObservedScore {
                    present,
                    z,
                    p,
                    score: None,
                    maximum_score: None,
                }
            })
            .collect();
        Ok(Observed {
            pattern_id: candidate.id,
            scores,
        })
    }

    fn score_pearson(
        &self,
        candidate: &Candidate,
        maxima: &mut pearson::Maxima,
        cancellation: &CancellationFlag,
    ) -> io::Result<Observed> {
        check_cancelled(cancellation)?;
        let (observed_counts, moments) = self.observe(candidate, true);
        let scores: Vec<_> = observed_counts
            .into_iter()
            .zip(&moments)
            .map(|(present, &moment)| {
                let p = pearson::tail(moment, present);
                ObservedScore {
                    present,
                    z: moment.score(present),
                    p,
                    // Rounded to f32 like the permutation maxima it is compared with.
                    score: Some(f64::from(pearson::score(p) as f32)),
                    maximum_score: Some(pearson::score(pearson::tail(
                        moment,
                        moment.maximum_count,
                    ))),
                }
            })
            .collect();
        let active: Vec<_> = scores
            .iter()
            .enumerate()
            .filter_map(|(label, score)| {
                let bound = score.maximum_score.unwrap_or_default();
                let bucket = maxima.record_bound(label, bound)?;
                (bound > 0.0).then_some((label, bucket, bound as f32))
            })
            .collect();
        if !active.is_empty() {
            let (groups, remainder) = candidate.positions.as_chunks::<4>();
            let split_counts = maxima.has_fixed_cut() && candidate.positions.len() >= 256;
            let mut counts = vec![0; moments.len()];
            let mut cache = vec![HashMap::new(); moments.len()];
            for (index, labels) in self.assignments.iter().enumerate() {
                if index.is_multiple_of(32) {
                    check_cancelled(cancellation)?;
                }
                let values = maxima.permutation(index);
                if active
                    .iter()
                    .all(|&(_, bucket, bound)| bound <= values[bucket])
                {
                    continue;
                }
                if split_counts {
                    pearson_label_counts(groups, remainder, labels, &mut counts);
                } else {
                    counts.fill(0);
                    for &position in &candidate.positions {
                        counts[usize::from(labels[position])] += 1;
                    }
                }
                for &(label, bucket, bound) in &active {
                    if bound > values[bucket] {
                        let value = *cache[label].entry(counts[label]).or_insert_with(|| {
                            pearson::score(pearson::tail(moments[label], counts[label])) as f32
                        });
                        values[bucket] = values[bucket].max(value);
                    }
                }
            }
        }
        Ok(Observed {
            pattern_id: candidate.id,
            scores,
        })
    }
}

fn pearson_label_counts(
    groups: &[[usize; 4]],
    remainder: &[usize],
    assignments: &[u16],
    counts: &mut [u32],
) {
    let mut first = [0; MAX_LABELS];
    let mut second = [0; MAX_LABELS];
    let mut third = [0; MAX_LABELS];
    let mut fourth = [0; MAX_LABELS];
    for &[a, b, c, d] in groups {
        first[usize::from(assignments[a])] += 1;
        second[usize::from(assignments[b])] += 1;
        third[usize::from(assignments[c])] += 1;
        fourth[usize::from(assignments[d])] += 1;
    }
    for &position in remainder {
        first[usize::from(assignments[position])] += 1;
    }
    for (label, count) in counts.iter_mut().enumerate() {
        *count = first[label] + second[label] + third[label] + fourth[label];
    }
}

#[derive(Clone)]
enum PermutationMaxima {
    Normal(Maxima),
    Pearson(pearson::Maxima),
}

impl PermutationMaxima {
    fn bytes(&self) -> usize {
        match self {
            Self::Normal(values) => values
                .iter()
                .map(|permutations| permutations.len() * size_of::<f64>())
                .sum(),
            Self::Pearson(values) => values.bytes(),
        }
    }

    fn floors(&self) -> Vec<f64> {
        match self {
            Self::Normal(values) => values
                .iter()
                .map(|values| values.iter().copied().fold(f64::INFINITY, f64::min))
                .collect(),
            Self::Pearson(_) => Vec::new(),
        }
    }

    fn local(&self) -> Self {
        let mut local = self.clone();
        if let Self::Pearson(pearson) = &mut local {
            pearson.clear_hypotheses();
        }
        local
    }

    fn merge(&mut self, local: Self) -> io::Result<()> {
        match (self, local) {
            (Self::Normal(global), Self::Normal(local)) => {
                for (global, local) in global.iter_mut().zip(local) {
                    for (global, local) in global.iter_mut().zip(local) {
                        *global = global.max(local);
                    }
                }
            }
            (Self::Pearson(global), Self::Pearson(local)) => global.merge(local),
            _ => {
                return Err(io::Error::other(
                    "permutation statistic changed during scoring",
                ));
            }
        }
        Ok(())
    }
}

pub fn stage(
    request: SignificanceRequest<'_>,
    pool: &rayon::ThreadPool,
    cancellation: &CancellationFlag,
) -> Result<StagedSignificance, MiningError> {
    if !(1..=MAX_PERMUTATIONS).contains(&request.permutations) {
        return Err(argument("expected 1 to 10000 permutations"));
    }
    if !(0.0 < request.alpha && request.alpha < 1.0) {
        return Err(argument("alpha must be strictly between 0 and 1"));
    }
    if matches!(request.statistic, Statistic::PearsonIii { .. })
        && (request.alpha * (request.permutations + 1) as f64).floor() < 1.0
    {
        return Err(argument(
            "too few permutations to calibrate testability at this alpha",
        ));
    }
    let fixed_cut = match request.statistic {
        Statistic::PearsonIii {
            testability_cut: Some(value),
        } => Some(pearson::cut_index(value).ok_or_else(|| {
            argument("testability cut must be between 0 and 30 on the 0.02 grid")
        })?),
        _ => None,
    };
    match std::fs::symlink_metadata(request.destination) {
        Ok(_) => return Err(argument("output already exists")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let (mine, mining_manifest_blake3) = read_manifest(request.bundle)?;
    let (units, unit_labels) = Units::read(request.unit_labels, &mine, cancellation)?;
    if request
        .permutations
        .saturating_mul(units.labels.len())
        .saturating_mul(size_of::<u16>())
        > MAX_ASSIGNMENT_BYTES
    {
        return Err(argument(
            "permutations and units require more than 512 MiB of label assignments",
        ));
    }
    let mut patterns = verified_component(request.bundle, &mine, PATTERNS, cancellation)?;
    let mut bitmaps = verified_component(request.bundle, &mine, BITMAPS, cancellation)?;
    let mut seed = SplitMix64(request.seed);
    let seeds = (0..request.permutations)
        .map(|_| seed.next())
        .collect::<Vec<_>>();
    let assignments = pool.install(|| {
        seeds
            .into_par_iter()
            .map(|seed| {
                check_cancelled(cancellation)?;
                Ok(units.permute(&mut SplitMix64(seed)))
            })
            .collect::<io::Result<Vec<_>>>()
    })?;
    let staging = StagingDirectory::create_beside(request.destination)?
        .ok_or_else(|| argument("output must name a new directory"))?;
    let mut output = ComponentWriter::create(&staging.join(OBSERVED))?;
    let mut maxima = match request.statistic {
        Statistic::NormalZ => {
            PermutationMaxima::Normal(vec![
                vec![f64::NEG_INFINITY; request.permutations];
                units.names.len()
            ])
        }
        Statistic::PearsonIii { .. } => PermutationMaxima::Pearson(pearson::Maxima::new(
            units.names.len(),
            request.permutations,
            fixed_cut,
        )),
    };
    let shard_count = (MAXIMA_SCRATCH_BYTES / maxima.bytes())
        .max(1)
        .min(pool.current_num_threads());
    let mut batch = Vec::with_capacity(BATCH_ROWS);
    let mut row = Vec::new();
    let mut offset = 0;
    let mut id = 0;
    loop {
        let mut bytes = 0;
        batch.clear();
        while batch.len() < BATCH_ROWS && bytes < BATCH_BYTES {
            check_cancelled(cancellation)?;
            row.clear();
            let read = (&mut patterns)
                .take(MAX_LIST_ROW_BYTES + 1)
                .read_until(b'\n', &mut row)?;
            if read == 0 {
                break;
            }
            if read as u64 > MAX_LIST_ROW_BYTES || id >= mine.patterns {
                return Err(argument(
                    "mining pattern component exceeds its declared size or row count",
                ));
            }
            let support: PatternSupport = serde_json::from_slice(&row).map_err(io::Error::other)?;
            let size = support.bitmap.bytes as u64;
            if support.bitmap.offset != offset || size > MAX_BITMAP_BYTES || size == 0 {
                return Err(argument("invalid or oversized support bitmap reference"));
            }
            let mut encoded = (&mut bitmaps).take(size);
            let bitmap = RoaringBitmap::deserialize_from(&mut encoded)?;
            if encoded.limit() != 0 || bitmap.len() != support.support {
                return Err(argument(
                    "support bitmap length or cardinality differs from pattern record",
                ));
            }
            let positions = bitmap
                .iter()
                .map(|unit| {
                    units.position(unit).ok_or_else(|| {
                        argument("bitmap contains a unit outside the tested selection")
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            batch.push(Candidate { id, positions });
            offset = offset
                .checked_add(size)
                .ok_or_else(|| argument("bitmap offset overflow"))?;
            bytes += size.max(support.support * size_of::<usize>() as u64);
            id += 1;
        }
        if batch.is_empty() {
            break;
        }
        let floors = maxima.floors();
        let scorer = Scorer {
            units: &units,
            assignments: &assignments,
            floors: &floors,
        };
        let results = pool.install(|| {
            batch
                .par_chunks(batch.len().div_ceil(shard_count))
                .map(|chunk| {
                    let mut local = maxima.local();
                    let scores = chunk
                        .iter()
                        .map(|candidate| match &mut local {
                            PermutationMaxima::Normal(local) => {
                                scorer.score(candidate, local, cancellation)
                            }
                            PermutationMaxima::Pearson(local) => {
                                scorer.score_pearson(candidate, local, cancellation)
                            }
                        })
                        .collect::<io::Result<Vec<_>>>()?;
                    Ok((scores, local))
                })
                .collect::<io::Result<Vec<_>>>()
        })?;
        for (scores, local) in results {
            for row in scores {
                write_json_line(&mut output, &row)?;
            }
            maxima.merge(local)?;
        }
    }
    if id != mine.patterns || !bitmaps.fill_buf()?.is_empty() {
        return Err(argument(
            "mining bundle has missing patterns or unreferenced bitmap bytes",
        ));
    }
    drop(assignments);
    let mut permutations = ComponentWriter::create(&staging.join(PERMUTATIONS))?;
    let (by_label, overall, testability_cut, testable_by_label) = match maxima {
        PermutationMaxima::Normal(by_label) => {
            let overall = (0..request.permutations)
                .map(|index| {
                    by_label
                        .iter()
                        .map(|values| values[index])
                        .fold(f64::NEG_INFINITY, f64::max)
                })
                .collect::<Vec<_>>();
            (by_label, overall, None, None)
        }
        PermutationMaxima::Pearson(maxima) => {
            let (cut, counts, overall) = maxima.calibrated(request.alpha);
            (Vec::new(), overall, Some(cut), Some(counts))
        }
    };
    for (permutation, &maximum) in overall.iter().enumerate() {
        check_cancelled(cancellation)?;
        let labels = if by_label.is_empty() {
            vec![None; units.names.len()]
        } else {
            by_label
                .iter()
                .map(|values| finite(values[permutation]))
                .collect()
        };
        write_json_line(
            &mut permutations,
            &Permutation {
                permutation,
                by_label: labels,
                overall: finite(maximum),
            },
        )?;
    }
    let critical_by_label = if by_label.is_empty() {
        vec![None; units.names.len()]
    } else {
        by_label
            .into_iter()
            .map(|values| critical(values, request.alpha))
            .collect()
    };
    let manifest = SignificanceManifest {
        schema: SCHEMA,
        kind: ManifestKind::Bundle,
        mining_manifest_blake3,
        candidate_selection_identity: mine.selection_identity,
        unit_labels,
        labels: units.names,
        units: units.labels.len(),
        patterns: mine.patterns,
        permutations: request.permutations,
        seed: request.seed,
        alpha: request.alpha,
        statistic: match request.statistic {
            Statistic::NormalZ => "stratified_hypergeometric_normal_z",
            Statistic::PearsonIii { .. } => "stratified_hypergeometric_pearson_iii",
        },
        randomization: "splitmix64_fisher_yates_v1",
        critical_by_label,
        critical_overall: critical(overall, request.alpha),
        testability_cut,
        testable_by_label,
        components: BTreeMap::from([
            (OBSERVED, output.finish()?),
            (PERMUTATIONS, permutations.finish()?),
        ]),
    };
    let mut writer = ComponentWriter::create(&staging.join(MANIFEST))?;
    write_json_line(&mut writer, &manifest)?;
    writer.finish()?;
    check_cancelled(cancellation)?;
    Ok(StagedSignificance {
        staging,
        destination: request.destination.to_owned(),
        manifest,
    })
}

fn critical(mut values: Vec<f64>, alpha: f64) -> Option<f64> {
    let rank = (alpha * (values.len() + 1) as f64).floor() as usize;
    if rank == 0 {
        return None;
    }
    let (_, value, _) =
        values.select_nth_unstable_by(rank - 1, |left, right| right.total_cmp(left));
    finite(*value)
}

fn finite(value: f64) -> Option<f64> {
    value.is_finite().then_some(value)
}

fn argument(message: impl Into<String>) -> MiningError {
    MiningError::Argument(message.into())
}

fn read_manifest(bundle: &Path) -> Result<(MineData, String), MiningError> {
    let mut bytes = Vec::new();
    super::open_input(&bundle.join(MANIFEST))?
        .take(MAX_LIST_ROW_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_LIST_ROW_BYTES {
        return Err(argument("mining manifest exceeds 8 MiB"));
    }
    let manifest: MineManifest = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if manifest.schema != MINING_SCHEMA || manifest.kind != "bundle" {
        return Err(argument("expected a lingrep.mine/v1 bundle manifest"));
    }
    Ok((manifest.data, blake3::hash(&bytes).to_hex().to_string()))
}

fn verified_component(
    bundle: &Path,
    mine: &MineData,
    name: &str,
    cancellation: &CancellationFlag,
) -> Result<BufReader<File>, MiningError> {
    let component = mine.components.get(name).ok_or_else(|| {
        argument(format!(
            "missing {name} in the mining bundle. Rebuild it with ling mine --bitmaps"
        ))
    })?;
    let mut file = super::open_input(&bundle.join(name))?;
    if file.metadata()?.len() != component.bytes {
        return Err(argument(format!(
            "{name} length differs from the mining manifest"
        )));
    }
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        check_cancelled(cancellation)?;
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    if hasher.finalize().to_hex().as_str() != component.blake3 {
        return Err(argument(format!(
            "{name} digest differs from the mining manifest"
        )));
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(BufReader::new(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_pearson_counts_include_the_remainder_and_overwrite_the_previous_totals() {
        let labels = [0, 63, 63, 0, 2, 63, 2, 2, 0, 63, 2];
        let positions = [10, 0, 2, 3, 4, 5, 7, 1, 6, 9, 8];
        let mut actual = [u32::MAX; MAX_LABELS];
        for len in 8..=positions.len() {
            let sample = &positions[..len];
            let (groups, remainder) = sample.as_chunks::<4>();
            pearson_label_counts(groups, remainder, &labels, &mut actual);
            let mut expected = [0; MAX_LABELS];
            for &position in sample {
                expected[usize::from(labels[position])] += 1;
            }
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn a_pearson_score_never_exceeds_the_maximum_of_its_own_labelling() {
        let labels = vec![0, 0, 1, 1, 1, 0, 1, 0, 1, 1, 0, 1];
        let units = Units {
            names: vec!["a".into(), "b".into()],
            labels: labels.clone(),
            strata: vec![Stratum {
                positions: (0..12).collect(),
                label_counts: vec![(0, 5), (1, 7)],
            }],
            ordinals: (0..12).collect(),
            stratum_by_position: vec![0; 12],
            full: true,
        };
        let assignments = [labels];
        let scorer = Scorer {
            units: &units,
            assignments: &assignments,
            floors: &[],
        };
        let mut maxima = pearson::Maxima::new(2, 1, Some(0));
        let mut observed = Vec::new();
        for size in 1..=11 {
            for start in 0..12 {
                let candidate = Candidate {
                    id: 0,
                    positions: (0..size).map(|step| (start + step * 5) % 12).collect(),
                };
                let scored = scorer
                    .score_pearson(&candidate, &mut maxima, &CancellationFlag::default())
                    .unwrap();
                observed.extend(scored.scores.into_iter().filter_map(|score| score.score));
            }
        }
        let maximum = f64::from(maxima.permutation(0)[0]);
        assert!(observed.len() > 100);
        assert!(observed.iter().all(|&score| score <= maximum));
    }

    #[test]
    fn exhaustive_stratified_null_respects_the_family_wise_level() {
        let stratum = |start: usize| Stratum {
            positions: (start..start + 5).collect(),
            label_counts: vec![(0, 2), (1, 3)],
        };
        let mut assignments = Vec::new();
        for first in 0..5 {
            for second in first + 1..5 {
                for third in 5..10 {
                    for fourth in third + 1..10 {
                        let mut labels = vec![1; 10];
                        for unit in [first, second, third, fourth] {
                            labels[unit] = 0;
                        }
                        assignments.push(labels);
                    }
                }
            }
        }
        let mut units = Units {
            names: vec!["a".into(), "b".into()],
            labels: assignments[0].clone(),
            strata: vec![stratum(0), stratum(5)],
            ordinals: (0..10).collect(),
            stratum_by_position: [0; 5].into_iter().chain([1; 5]).collect(),
            full: true,
        };
        let candidates = [
            Candidate {
                id: 0,
                positions: vec![0, 1, 5, 6],
            },
            Candidate {
                id: 1,
                positions: vec![2, 3, 7, 8],
            },
            Candidate {
                id: 2,
                positions: vec![4, 9],
            },
        ];
        let cancellation = CancellationFlag::default();
        let mut maxima = vec![vec![f64::NEG_INFINITY; 100]; 2];
        for candidate in &candidates {
            let floors = maxima
                .iter()
                .map(|scores| scores.iter().copied().fold(f64::INFINITY, f64::min))
                .collect::<Vec<_>>();
            Scorer {
                units: &units,
                assignments: &assignments,
                floors: &floors,
            }
            .score(candidate, &mut maxima, &cancellation)
            .unwrap();
        }
        let mut rejections = 0;
        for (permutation, labels) in assignments.iter().enumerate() {
            units.labels.clone_from(labels);
            let mut reference = [f64::NEG_INFINITY; 2];
            for candidate in &candidates {
                for (label, maximum) in reference.iter_mut().enumerate() {
                    let counts = assignments
                        .iter()
                        .map(|labels| {
                            candidate
                                .positions
                                .iter()
                                .filter(|&&position| usize::from(labels[position]) == label)
                                .count() as f64
                        })
                        .collect::<Vec<_>>();
                    let mean = counts.iter().sum::<f64>() / 100.0;
                    let variance = counts
                        .iter()
                        .map(|count| (count - mean).powi(2))
                        .sum::<f64>()
                        / 100.0;
                    *maximum = maximum.max((counts[permutation] - mean) / variance.sqrt());
                }
            }
            for (scores, reference) in maxima.iter().zip(reference) {
                assert!((scores[permutation] - reference).abs() < 1e-12);
            }
            let observed = maxima[0][permutation].max(maxima[1][permutation]);
            let tail_count = maxima[0]
                .iter()
                .zip(&maxima[1])
                .filter(|&(left, right)| left.max(*right) >= observed)
                .count();
            rejections += usize::from(tail_count <= 5);
        }
        assert!(
            (1..=5).contains(&rejections),
            "{rejections} out of 100 assignments"
        );
    }
}
