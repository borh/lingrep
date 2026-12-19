//! Validates campaign manifests and computes verdicts from recorded observations.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::stats::{Block, Effect, EstimateError, geometric_mean, paired_effect};

/// Evidence tier that sets required per-catalog coverage and default escalation ladder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// Single fresh-process A/B pair per supported mode; succeeds only when every mode improves
    /// by at least 20%.
    #[value(name = "1")]
    One,
    /// Paired blocks on primary and affected catalogs, screen pairs on unaffected catalogs.
    #[value(name = "2")]
    Two,
    /// Paired blocks on every substantive catalog.
    #[value(name = "3")]
    Three,
}

impl Tier {
    /// Default escalation ladder used when a campaign does not specify one.
    #[must_use]
    pub fn default_ladder(self) -> Vec<usize> {
        match self {
            Self::One => vec![1],
            Self::Two => vec![3, 8, 20],
            Self::Three => vec![5, 12, 30],
        }
    }

    /// Minimum first-rung block count permitted for this tier.
    #[must_use]
    pub fn first_look_floor(self) -> usize {
        match self {
            Self::One => 1,
            Self::Two => 3,
            Self::Three => 5,
        }
    }

    /// Tier 1 early-stop threshold (`0.20`), or `None` for other tiers.
    #[must_use]
    pub fn decisive_improvement(self) -> Option<f64> {
        matches!(self, Self::One).then_some(0.20)
    }
}

/// Catalog role in campaign coverage and aggregation.
///
/// Mirrors `lingrep_core::testing::catalogs::GuardrailRole` without depending on `lingrep-core`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Substantive,
    Floor,
}

/// Catalog entry sealed inside a manifest so adjudication uses the suite declared with the
/// campaign.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignCatalog {
    pub path: String,
    pub role: Role,
    /// Regime tag names rendered from `lingrep-core`'s `RuntimeRegime`.
    pub regimes: BTreeSet<String>,
}

/// Metric measured for each campaign run.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum Metric {
    Wall,
    User,
    PeakRss,
}

impl Metric {
    /// Metrics that participate in campaign verdicts; system time is recorded but not adjudicated.
    pub const VERDICT_BEARING: [Self; 3] = [Self::Wall, Self::User, Self::PeakRss];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Wall => "wall",
            Self::User => "user",
            Self::PeakRss => "peak_rss",
        }
    }
}

/// Dominant bottleneck bound from `docs/PERFORMANCE_REQUIREMENTS.md` declared before proposing a
/// change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
#[value(rename_all = "kebab-case")]
pub enum Bound {
    Work,
    Algorithmic,
    Io,
    AsyncRuntime,
    Allocation,
    MemoryBandwidth,
    MemoryLatency,
    Branch,
    Compute,
    Synchronisation,
    InstructionCache,
}

/// Leverage-ladder rung occupied by the candidate change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
#[value(rename_all = "kebab-case")]
pub enum LadderRung {
    EliminateWork,
    BetterAlgorithm,
    CheaperBoundaries,
    Representation,
    Parallelism,
    Vectorisation,
    MicroOptimisation,
}

/// Absolute performance ceiling whose achievement ends optimization.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub catalog: String,
    pub metric: Metric,
    /// Upper bound that the candidate arm's mean must stay below.
    pub below: f64,
}

/// Cargo build profile settings used to compile the arms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildProfile {
    pub profile: String,
    pub lto: String,
    pub codegen_units: u32,
}

/// Host hardware and toolchain metadata sealed in the manifest for per-block provenance checks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub cpu_model: String,
    pub kernel: String,
    pub rustc: String,
}

/// Content-addressed build arm identified by `binary_digest`, with `commit` recorded for
/// provenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arm {
    pub label: String,
    pub commit: String,
    pub binary_digest: String,
}

/// Baseline (`a`) and candidate (`b`) arms compared by a campaign.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arms {
    pub a: Arm,
    pub b: Arm,
}

impl Arms {
    #[must_use]
    pub fn get(&self, id: ArmId) -> &Arm {
        match id {
            ArmId::A => &self.a,
            ArmId::B => &self.b,
        }
    }
}

/// Identifier for one of a campaign's two arms.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lowercase")]
pub enum ArmId {
    A,
    B,
}

impl std::fmt::Display for ArmId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use clap::ValueEnum as _;
        let value = self
            .to_possible_value()
            .expect("every arm has a command-line spelling");
        formatter.write_str(value.get_name())
    }
}

/// Method used to establish a workload input's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadKind {
    /// Regular file rehashed before each run.
    File,
    /// Prepared V1 corpus artifact authenticated via its manifest's recorded identity (component
    /// digests, dictionary fingerprint, token schema, and document inventory) rather than
    /// rehashing multi-gigabyte files per run.
    PreparedArtifact,
}

/// Sealed workload input and content identity measured by the campaign.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkloadInput {
    pub path: String,
    pub kind: WorkloadKind,
    pub identity: String,
}

/// Sealed method for digesting each run's JSONL output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputCapture {
    /// Write output to a file, then hash it.
    #[default]
    File,
    /// Pipe output through `lingrep-perf digest-stream` without writing it to disk.
    Stream,
}

impl OutputCapture {
    /// Returns `true` for the default (`File`) mode so serde omits the field and preserves
    /// archived manifest digests.
    #[must_use]
    pub fn is_default(&self) -> bool {
        matches!(self, Self::File)
    }
}

/// One token in the sealed per-run command template, compared verbatim against observed argv.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateArg {
    /// Literal argument reproduced in place.
    Literal(String),
    /// Placeholder replaced with the catalog path under measurement.
    Catalog,
    /// Placeholder replaced with the prepared corpus assigned to the catalog.
    Corpus,
}

impl TemplateArg {
    /// Template placeholder spelling for [`TemplateArg::Catalog`].
    pub const CATALOG_HOLE: &'static str = "{catalog}";
    /// Template placeholder spelling for [`TemplateArg::Corpus`].
    pub const CORPUS_HOLE: &'static str = "{corpus}";

    /// Parses a template argument token, returning an error on unknown `{...}` placeholders,
    /// newlines, or NUL bytes.
    pub fn parse(token: &str) -> Result<Self, String> {
        if token == Self::CATALOG_HOLE {
            return Ok(Self::Catalog);
        }
        if token == Self::CORPUS_HOLE {
            return Ok(Self::Corpus);
        }
        if token.starts_with('{') && token.ends_with('}') && token.len() > 2 {
            return Err(format!(
                "{token} is not a template hole. The holes are {} and {}",
                Self::CATALOG_HOLE,
                Self::CORPUS_HOLE,
            ));
        }
        if token.contains('\n') || token.contains('\0') {
            return Err(format!(
                "a template argument may not contain a newline or a NUL: {token:?}"
            ));
        }
        Ok(Self::Literal(token.to_owned()))
    }
}

/// Immutable campaign declaration sealed by [`Manifest::digest`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub campaign: String,
    pub tier: Tier,
    pub bound: Bound,
    pub runner_up_bound: Option<Bound>,
    pub profile_evidence: Option<String>,
    pub ladder_rung: LadderRung,
    pub target: Option<Target>,
    pub primary_catalog: String,
    pub primary_metric: Metric,
    pub affected_regimes: BTreeSet<String>,
    /// Guardrail catalog suite captured when the campaign was declared.
    pub catalogs: Vec<CampaignCatalog>,
    /// Supported execution modes; Tier 1 requires at least one observation per declared mode.
    #[serde(default)]
    pub modes: Vec<String>,
    pub minimum_useful_effect_pct: f64,
    pub guardrail_ceilings_pct: BTreeMap<Metric, f64>,
    pub escalation_ladder: Vec<usize>,
    /// A/A wall-time acceptance band, as a percentage on either side of `1.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_wall_tolerance_pct: Option<f64>,
    /// Untimed warm-up executions per arm run before measuring and on resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmup_runs_per_arm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_rig: Option<crate::calibration::MeasurementRig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_at_unix_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration: Option<crate::calibration::CalibrationReference>,
    pub build: BuildProfile,
    pub machine: Machine,
    pub arms: Arms,
    /// Sealed workload inputs; must be non-empty for adjudication.
    #[serde(default)]
    pub workload: Vec<WorkloadInput>,
    /// Mapping from catalog path to prepared artifact path; omitted during serialization when
    /// empty to preserve archived manifest digests.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub catalog_corpora: BTreeMap<String, String>,
    /// Worker pool size sealed for all runs, or `None` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers: Option<u32>,
    /// Method used to hash each run's output.
    #[serde(default, skip_serializing_if = "OutputCapture::is_default")]
    pub output_capture: OutputCapture,
    /// Sealed command template; omitted during serialization when empty, in which case command
    /// checking is skipped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_template: Vec<TemplateArg>,
}

impl Manifest {
    /// Unkeyed BLAKE3 digest over canonical JSON encoding (struct fields in declaration order,
    /// ordered maps and sets).
    ///
    /// Returns `None` if serialization fails so callers surface [`Refusal::ManifestNotDigestible`].
    /// Non-finite floats serialize as JSON `null` and are checked separately by
    /// [`Refusal::NonFiniteThreshold`].
    #[must_use]
    pub fn digest(&self) -> Option<String> {
        let canonical = serde_json::to_vec(self).ok()?;
        Some(format!("blake3:{}", blake3::hash(&canonical).to_hex()))
    }

    /// Reconstructs the sealed argv for `catalog`, or returns `Ok(None)` when `command_template`
    /// is empty.
    ///
    /// # Errors
    ///
    /// Returns [`TemplateResolutionError::CorpusNotMapped`] when `command_template` contains
    /// `{corpus}` and `catalog` has no entry in `catalog_corpora`.
    pub fn expected_argv(
        &self,
        catalog: &str,
    ) -> Result<Option<Vec<String>>, TemplateResolutionError> {
        if self.command_template.is_empty() {
            return Ok(None);
        }
        let corpus = if self
            .command_template
            .iter()
            .any(|argument| matches!(argument, TemplateArg::Corpus))
        {
            Some(self.catalog_corpora.get(catalog).ok_or_else(|| {
                TemplateResolutionError::CorpusNotMapped {
                    catalog: catalog.to_owned(),
                }
            })?)
        } else {
            None
        };
        Ok(Some(
            self.command_template
                .iter()
                .map(|argument| match argument {
                    TemplateArg::Literal(text) => text.clone(),
                    TemplateArg::Catalog => catalog.to_owned(),
                    TemplateArg::Corpus => corpus
                        .expect("the corpus hole was resolved before reconstruction")
                        .clone(),
                })
                .collect(),
        ))
    }
}

/// Error returned when a sealed command template cannot be resolved for a catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateResolutionError {
    /// `command_template` contains `{corpus}`, but `catalog_corpora` has no entry for `catalog`.
    CorpusNotMapped { catalog: String },
}

impl std::fmt::Display for TemplateResolutionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CorpusNotMapped { catalog } => write!(
                formatter,
                "sealed command requires a prepared corpus for {catalog}, but the manifest \
                 maps none"
            ),
        }
    }
}

impl std::error::Error for TemplateResolutionError {}

/// One recorded execution run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    /// Manifest digest that this observation is bound to.
    pub manifest_digest: String,
    /// Arm-specific digest of argv, allowlisted environment, affinity, workers, rehashed binary,
    /// observed input digests, and machine identity; comparable only within one arm.
    pub exec_fingerprint: String,
    /// Cross-arm digest covering everything in `exec_fingerprint` except the arm binary.
    #[serde(default)]
    pub input_fingerprint: String,
    /// Digest of run output with `RUN_VARIANT_FIELDS` neutralized.
    pub output_digest: String,
    pub catalog: String,
    pub arm: ArmId,
    pub block: usize,
    /// Position within the block: `0..4` for a full block and `0..2` for a screen pair.
    pub order: usize,
    pub mode: Option<String>,
    pub ok: bool,
    pub wall_s: f64,
    pub user_s: f64,
    pub sys_s: f64,
    pub peak_rss_kb: f64,
}

impl Observation {
    fn metric(&self, metric: Metric) -> f64 {
        match metric {
            Metric::Wall => self.wall_s,
            Metric::User => self.user_s,
            Metric::PeakRss => self.peak_rss_kb,
        }
    }
}

/// Unsealed post-hoc primary-metric selection appended after sealing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricSelection {
    pub metric: Metric,
    /// Required non-blank rationale for the selection.
    pub reason: String,
}

/// Campaign manifest, seal digest, observations, and post-hoc metric selections.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Campaign {
    pub manifest: Manifest,
    pub manifest_digest: String,
    pub observations: Vec<Observation>,
    /// Append-only audit log of post-hoc primary-metric changes; does not alter the alpha budget,
    /// which already covers all [`Metric::VERDICT_BEARING`] metrics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selections: Vec<MetricSelection>,
}

impl Campaign {
    /// Verifies the manifest digest and every observation's `manifest_digest` link.
    pub fn verify_seal(&self) -> Result<(), Refusal> {
        let recomputed = self
            .manifest
            .digest()
            .ok_or(Refusal::ManifestNotDigestible)?;
        if recomputed != self.manifest_digest {
            return Err(Refusal::ManifestAltered {
                recorded: self.manifest_digest.clone(),
                recomputed,
            });
        }
        for observation in &self.observations {
            if observation.manifest_digest != self.manifest_digest {
                return Err(Refusal::ManifestDigestMismatch {
                    catalog: observation.catalog.clone(),
                    found: observation.manifest_digest.clone(),
                });
            }
        }
        Ok(())
    }

    /// Returns the last post-hoc metric selection, or `manifest.primary_metric` if none exist.
    #[must_use]
    pub fn effective_primary_metric(&self) -> Metric {
        self.selections
            .last()
            .map_or(self.manifest.primary_metric, |selection| selection.metric)
    }

    /// Number of simultaneous decisions in the Bonferroni alpha budget:
    /// `escalation_ladder.len().max(1) * Metric::VERDICT_BEARING.len()`.
    #[must_use]
    pub fn decisions(&self) -> usize {
        self.manifest
            .escalation_ladder
            .len()
            .max(1)
            .saturating_mul(Metric::VERDICT_BEARING.len())
    }
}

/// Appends a post-hoc primary-metric selection without resealing the manifest.
///
/// Separate from [`adjudicate`], which does not mutate the campaign.
///
/// # Errors
///
/// Returns a seal [`Refusal`] if verification fails, [`Refusal::SelectionReasonEmpty`] if `reason`
/// is blank, or [`Refusal::SelectionRepeatsMetric`] if `metric` is already active.
pub fn reselect(campaign: &mut Campaign, metric: Metric, reason: &str) -> Result<(), Refusal> {
    campaign.verify_seal()?;
    if reason.trim().is_empty() {
        return Err(Refusal::SelectionReasonEmpty);
    }
    if campaign.effective_primary_metric() == metric {
        return Err(Refusal::SelectionRepeatsMetric { metric });
    }
    campaign.selections.push(MetricSelection {
        metric,
        reason: reason.trim().to_owned(),
    });
    Ok(())
}

/// Writes `campaign` as pretty JSON via a temporary sibling file and atomic rename.
///
/// # Errors
///
/// Returns an I/O error if serialization, writing, or renaming fails.
pub fn write(path: &std::path::Path, campaign: &Campaign) -> Result<(), std::io::Error> {
    let rendered = serde_json::to_vec_pretty(campaign)?;
    let temporary = path.with_extension("json.writing");
    std::fs::write(&temporary, rendered)?;
    std::fs::rename(&temporary, path)
}

/// Average arm-A CPU occupancy per catalog: `mean(user) / (mean(wall) * workers)`.
///
/// Returns an empty map when `manifest.workers` is `None` or `0`. This ratio is not an Amdahl
/// bound because `user` includes non-pool threads and CPU overlaps with I/O.
#[must_use]
pub fn worker_normalized_cpu_occupancy(campaign: &Campaign) -> BTreeMap<String, f64> {
    let Some(workers) = campaign.manifest.workers else {
        return BTreeMap::new();
    };
    if workers == 0 {
        return BTreeMap::new();
    }
    let mut totals: BTreeMap<String, (f64, f64, usize)> = BTreeMap::new();
    for observation in &campaign.observations {
        if observation.arm != ArmId::A || !observation.ok {
            continue;
        }
        let entry = totals.entry(observation.catalog.clone()).or_default();
        entry.0 += observation.wall_s;
        entry.1 += observation.user_s;
        entry.2 += 1;
    }
    totals
        .into_iter()
        .filter_map(|(catalog, (wall, user, count))| {
            if count == 0 || wall <= 0.0 {
                return None;
            }
            let mean_wall = wall / count as f64;
            let mean_user = user / count as f64;
            Some((catalog, mean_user / (mean_wall * f64::from(workers))))
        })
        .collect()
}

/// Formats a planning note estimating the user-time reduction implied by
/// `minimum_useful_effect_pct / occupancy`, or `None` if `manifest.primary_metric != Metric::Wall`
/// or primary occupancy is unavailable.
#[must_use]
pub fn wall_planning_estimate(campaign: &Campaign) -> Option<String> {
    let manifest = &campaign.manifest;
    if manifest.primary_metric != Metric::Wall {
        return None;
    }
    let occupancy = *worker_normalized_cpu_occupancy(campaign).get(&manifest.primary_catalog)?;
    if occupancy <= 0.0 {
        return None;
    }
    let implied = manifest.minimum_useful_effect_pct / occupancy;
    Some(if implied >= 100.0 {
        format!(
            "Reaching the declared {:.2}% wall effect on {} implies removing about {implied:.0}% \
             of its user time, which is more user time than there is (occupancy {occupancy:.2}). \
             No CPU-only change reaches this bar; a wall bound over an I/O or decode change is \
             another matter.",
            manifest.minimum_useful_effect_pct, manifest.primary_catalog,
        )
    } else {
        format!(
            "Reaching the declared {:.2}% wall effect on {} implies removing about {implied:.0}% \
             of its user time (occupancy {occupancy:.2}).",
            manifest.minimum_useful_effect_pct, manifest.primary_catalog,
        )
    })
}

/// Validation failure preventing campaign adjudication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    InvalidCalibration,
    /// An observation failed (`!ok`) or contains a non-positive or non-finite measurement.
    FailedRun {
        catalog: String,
        block: usize,
    },
    /// An observation's `manifest_digest` differs from the campaign's `manifest_digest`.
    ManifestDigestMismatch {
        catalog: String,
        found: String,
    },
    /// Recomputed manifest digest differs from the recorded `manifest_digest`.
    ManifestAltered {
        recorded: String,
        recomputed: String,
    },
    /// The manifest failed JSON serialization.
    ManifestNotDigestible,
    /// A threshold field (`minimum_useful_effect_pct`, guardrail ceiling, or `target.below`) is
    /// non-finite.
    NonFiniteThreshold {
        field: String,
    },
    /// Observations for the same catalog and arm have differing `exec_fingerprint` values.
    ExecFingerprintDiffers {
        catalog: String,
        arm: ArmId,
    },
    /// Observations for the same catalog have differing `input_fingerprint` values.
    InputFingerprintDiffers {
        catalog: String,
    },
    /// `manifest.workload` is empty.
    WorkloadNotDeclared,
    /// Observations for the same catalog produced more than one distinct `output_digest`.
    OutputParityBroken {
        catalog: String,
        digests: usize,
    },
    /// A block's arm sequence is not a balanced ABBA/BAAB block or A/B screen pair.
    UnbalancedArms {
        catalog: String,
        block: usize,
    },
    /// A catalog has fewer completed units than required by its tier.
    CoverageShort {
        catalog: String,
        required: usize,
        found: usize,
    },
    /// A catalog in `manifest.catalogs` has no observations.
    CatalogNotMeasured {
        catalog: String,
    },
    /// `escalation_ladder` is empty, not strictly increasing, or starts below the tier floor.
    InvalidLadder {
        ladder: Vec<usize>,
    },
    /// `manifest.build.profile` is not `"release"`.
    NotAReleaseBuild {
        profile: String,
    },
    /// `manifest.profile_evidence` is absent or blank.
    BoundWithoutProfileEvidence,
    /// A reselection specifies the currently active primary metric.
    SelectionRepeatsMetric {
        metric: Metric,
    },
    /// A reselection has a blank reason.
    SelectionReasonEmpty,
    /// A mode declared in Tier 1 `manifest.modes` has no observations.
    ModeNotMeasured {
        mode: String,
    },
    /// `manifest.primary_catalog` is not listed in `manifest.catalogs`.
    UnknownPrimaryCatalog {
        catalog: String,
    },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidCalibration => write!(
                formatter,
                "calibration requires identical binaries, one wall-time catalog, a finite tolerance in (0, 100), and exactly the declared fixed blocks"
            ),
            Self::FailedRun { catalog, block } => write!(
                formatter,
                "{catalog} block {block} contains a failed or invalid run; \
                 a campaign with a broken run is not adjudicated"
            ),
            Self::ManifestAltered {
                recorded,
                recomputed,
            } => write!(
                formatter,
                "the manifest digests to {recomputed} but records {recorded}; it was edited \
                 after it was declared, and a campaign is judged against the manifest it \
                 was measured under"
            ),
            Self::ManifestNotDigestible => write!(
                formatter,
                "the manifest holds a value JSON cannot encode, so it has no digest and \
                 was never valid"
            ),
            Self::NonFiniteThreshold { field } => write!(
                formatter,
                "{field} is not a finite number; every comparison against it is false, so \
                 this campaign would produce a confident wrong verdict"
            ),
            Self::ManifestDigestMismatch { catalog, found } => write!(
                formatter,
                "{catalog} carries manifest digest {found}, which is not this \
                 manifest's; the manifest was edited after these runs"
            ),
            Self::InputFingerprintDiffers { catalog } => write!(
                formatter,
                "{catalog} was measured over more than one distinct input, command line, \
                 environment or machine; the two arms did not face the same workload and \
                 their difference is not attributable to the change"
            ),
            Self::WorkloadNotDeclared => write!(
                formatter,
                "the manifest declares no workload, so nothing identifies what was measured \
                 beyond a path inside the command line, and a path is not an identity"
            ),
            Self::ExecFingerprintDiffers { catalog, arm } => write!(
                formatter,
                "{catalog} arm {arm} executed more than one distinct command, \
                 binary, input or machine across its blocks"
            ),
            Self::OutputParityBroken { catalog, digests } => write!(
                formatter,
                "{catalog} produced {digests} distinct outputs; output parity \
                 is mandatory and this campaign does not have it"
            ),
            Self::UnbalancedArms { catalog, block } => write!(
                formatter,
                "{catalog} block {block} is not a balanced ABBA/BAAB block or \
                 a single A/B screen pair"
            ),
            Self::CoverageShort {
                catalog,
                required,
                found,
            } => write!(
                formatter,
                "{catalog} has {found} of the {required} blocks its tier requires"
            ),
            Self::CatalogNotMeasured { catalog } => write!(
                formatter,
                "{catalog} is in the guardrail suite but was never measured"
            ),
            Self::InvalidLadder { ladder } => write!(
                formatter,
                "escalation ladder {ladder:?} must be non-empty, strictly \
                 increasing, and start at or above the tier floor"
            ),
            Self::NotAReleaseBuild { profile } => write!(
                formatter,
                "arms were built with profile {profile}; an unoptimized build \
                 invalidates everything downstream"
            ),
            Self::BoundWithoutProfileEvidence => write!(
                formatter,
                "the named bound has no recorded profile evidence"
            ),
            Self::SelectionRepeatsMetric { metric } => write!(
                formatter,
                "{} is already the active primary metric",
                metric.name()
            ),
            Self::SelectionReasonEmpty => write!(
                formatter,
                "a metric reselection requires a non-blank reason"
            ),
            Self::ModeNotMeasured { mode } => {
                write!(formatter, "tier 1 mode {mode} has no recorded observations")
            }
            Self::UnknownPrimaryCatalog { catalog } => write!(
                formatter,
                "the primary catalog {catalog} is not in the guardrail suite"
            ),
        }
    }
}

/// Required measurement coverage for a catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    /// Paired ABBA blocks yielding a confidence interval.
    Blocks(usize),
    /// Single fresh-process A/B pair yielding a point estimate only.
    ScreenPair,
}

impl Coverage {
    #[must_use]
    pub fn units(self) -> usize {
        match self {
            Self::Blocks(count) => count,
            Self::ScreenPair => 1,
        }
    }
}

/// Required coverage for `catalog` under `manifest`, per `docs/PERFORMANCE_REQUIREMENTS.md`.
///
/// A/A calibration uses its fixed ladder block count.
#[must_use]
pub fn required_coverage(manifest: &Manifest, catalog: &CampaignCatalog) -> Coverage {
    if manifest.calibration_wall_tolerance_pct.is_some()
        && let [blocks] = manifest.escalation_ladder.as_slice()
    {
        return Coverage::Blocks(*blocks);
    }
    let is_primary = catalog.path == manifest.primary_catalog;
    let is_affected = catalog
        .regimes
        .iter()
        .any(|regime| manifest.affected_regimes.contains(regime));

    match manifest.tier {
        Tier::One => Coverage::ScreenPair,
        Tier::Two => {
            if is_primary || is_affected {
                Coverage::Blocks(3)
            } else {
                Coverage::ScreenPair
            }
        }
        Tier::Three => {
            if is_primary || is_affected {
                Coverage::Blocks(5)
            } else if catalog.role == Role::Substantive {
                Coverage::Blocks(3)
            } else {
                Coverage::ScreenPair
            }
        }
    }
}

/// Returns `2` for block 0 of a screen-pair catalog and `4` for every other block.
#[must_use]
pub fn block_width(manifest: &Manifest, catalog: &str, index: usize) -> usize {
    let screened = manifest
        .catalogs
        .iter()
        .find(|entry| entry.path == catalog)
        .is_some_and(|entry| required_coverage(manifest, entry) == Coverage::ScreenPair);
    if screened && index == 0 { 2 } else { 4 }
}

/// Per-catalog completion state and next expected `(block, order)` position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// `true` once the two-run screen at block 0 is complete; always `false` for block-coverage
    /// catalogs.
    pub screened: bool,
    /// Completed four-run blocks; only these count toward escalation ladder rungs.
    pub blocks: usize,
    /// Runs recorded in the current incomplete unit, or `0` if none.
    pub partial_runs: usize,
    /// Expected `(block, order)` for the next recorded observation.
    pub next: (usize, usize),
    /// Total runs in block `next.0` (`2` or `4`).
    pub next_width: usize,
}

/// Computes completion progress for `catalog` by scanning block indices in order until the first
/// incomplete block.
#[must_use]
pub fn progress(campaign: &Campaign, catalog: &str) -> Progress {
    let manifest = &campaign.manifest;
    let mut per_block: BTreeMap<usize, usize> = BTreeMap::new();
    for observation in &campaign.observations {
        if observation.catalog == catalog {
            *per_block.entry(observation.block).or_default() += 1;
        }
    }

    let screen_first = block_width(manifest, catalog, 0) == 2;
    let mut index = 0;
    let mut blocks = 0;
    loop {
        let width = block_width(manifest, catalog, index);
        let runs = per_block.get(&index).copied().unwrap_or(0);
        if runs < width {
            return Progress {
                screened: screen_first && index > 0,
                blocks,
                partial_runs: runs,
                next: (index, runs),
                next_width: width,
            };
        }
        if width == 4 {
            blocks += 1;
        }
        index += 1;
    }
}

/// Adjudication outcome for one `(catalog, metric)` stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamOutcome {
    /// Confidence interval lies entirely at or above the guardrail ceiling.
    RejectGuardrail,
    /// Confidence interval extends above the guardrail ceiling.
    UnresolvedGuardrail,
    /// Screen-pair point estimate exceeds the guardrail ceiling; promotes the catalog to blocks
    /// rather than rejecting.
    EscalateGuardrail,
    /// Screen-pair point estimate is within the guardrail ceiling (no confidence interval).
    Screened,
    /// Confidence interval lies within the guardrail ceiling.
    Within,
}

/// Adjudicated effect and outcome for one `(catalog, metric)` stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub catalog: String,
    pub metric: Metric,
    pub effect: Effect,
    pub outcome: StreamOutcome,
}

/// Campaign adjudication verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Primary interval lies at or below the minimum useful effect ratio.
    Win,
    /// Primary interval cleared its bar after a guardrail that blocked an earlier look cleared
    /// on escalation; requires a fresh fixed-size confirmation campaign.
    WinPendingConfirmation { unblocked_by: String },
    /// Primary interval lies entirely at or above parity (`1.0`).
    RevertPrimaryRegressed,
    /// Primary interval lies below parity (`1.0`) but above the minimum useful effect ratio.
    RevertBelowMinimum,
    /// Primary interval straddles a decision boundary before the last ladder rung.
    Inconclusive,
    /// Primary or guardrail interval remains unresolved at the last ladder rung.
    InconclusiveExhausted,
    /// A guardrail interval lies at or above its ceiling.
    RejectGuardrail { catalog: String, metric: Metric },
    /// A guardrail interval extends above its ceiling before the last ladder rung.
    UnresolvedGuardrail { catalog: String, metric: Metric },
    /// A guardrail screen-pair point estimate exceeds its ceiling; promote that catalog to blocks.
    EscalateGuardrail { catalog: String, metric: Metric },
    /// Tier 1 screen ratio did not clear the 20% improvement threshold.
    NotDecisive,
}

/// A diagnostic for a catalog whose user-time interval excludes parity while its wall-time interval includes parity; it does not change the verdict.
#[derive(Clone, Debug, PartialEq)]
pub struct ExternallyPaced {
    pub catalog: String,
    /// Wall-time effect whose interval includes `1.0`.
    pub wall: Effect,
    /// User-time effect whose interval lies strictly below `1.0`.
    pub user: Effect,
}

fn externally_paced(streams: &[Stream]) -> Vec<ExternallyPaced> {
    let mut flagged = Vec::new();
    let mut catalogs: Vec<&str> = streams.iter().map(|s| s.catalog.as_str()).collect();
    catalogs.dedup();
    for catalog in catalogs {
        let find = |metric: Metric| {
            streams
                .iter()
                .find(|s| s.catalog == catalog && s.metric == metric)
                .map(|s| s.effect)
        };
        let (Some(wall), Some(user)) = (find(Metric::Wall), find(Metric::User)) else {
            continue;
        };
        if wall.is_screen() || user.is_screen() {
            continue;
        }
        if wall.low <= 1.0 && 1.0 <= wall.high && user.high < 1.0 {
            flagged.push(ExternallyPaced {
                catalog: catalog.to_owned(),
                wall,
                user,
            });
        }
    }
    flagged
}

/// Complete adjudication result for a validated campaign.
#[derive(Clone, Debug, PartialEq)]
pub struct Adjudication {
    pub calibration: crate::calibration::CalibrationAssessment,
    pub verdict: Verdict,
    pub streams: Vec<Stream>,
    /// Equal-weight geometric mean over substantive catalogs on `primary_metric`, or `None` if no
    /// substantive catalog produced an estimate.
    pub aggregate: Option<f64>,
    /// `true` if any ratio included in `aggregate` came from a screen pair rather than blocks.
    pub aggregate_includes_screens: bool,
    /// One-based ladder look reached by the primary catalog's block count.
    pub look: usize,
    /// Declared escalation ladder length.
    pub looks: usize,
    /// Simultaneous decisions priced by Bonferroni (`looks * Metric::VERDICT_BEARING.len()`).
    pub decisions: usize,
    /// Effective primary metric evaluated for `verdict`.
    pub primary_metric: Metric,
    /// `Some` when `manifest.target` is declared.
    pub target_met: Option<bool>,
    /// Catalogs flagged as externally paced; see [`ExternallyPaced`].
    pub externally_paced: Vec<ExternallyPaced>,
}

#[expect(
    clippy::too_many_lines,
    reason = "validation checks run in contract order; splitting them across helpers would \
              obscure precedence"
)]
fn check_refusals(
    campaign: &Campaign,
    grouped: &BTreeMap<String, BTreeMap<usize, Vec<&Observation>>>,
) -> Result<(), Refusal> {
    let manifest = &campaign.manifest;
    let catalogs = &manifest.catalogs;

    campaign.verify_seal()?;

    if !manifest.minimum_useful_effect_pct.is_finite() {
        return Err(Refusal::NonFiniteThreshold {
            field: "minimum_useful_effect_pct".to_owned(),
        });
    }
    for (metric, ceiling) in &manifest.guardrail_ceilings_pct {
        if !ceiling.is_finite() {
            return Err(Refusal::NonFiniteThreshold {
                field: format!("guardrail_ceilings_pct.{}", metric.name()),
            });
        }
    }
    if let Some(target) = &manifest.target
        && !target.below.is_finite()
    {
        return Err(Refusal::NonFiniteThreshold {
            field: "target.below".to_owned(),
        });
    }

    if manifest.build.profile != "release" {
        return Err(Refusal::NotAReleaseBuild {
            profile: manifest.build.profile.clone(),
        });
    }
    if manifest
        .profile_evidence
        .as_ref()
        .is_none_or(|evidence| evidence.trim().is_empty())
    {
        return Err(Refusal::BoundWithoutProfileEvidence);
    }

    if manifest.workload.is_empty() {
        return Err(Refusal::WorkloadNotDeclared);
    }

    let ladder = &manifest.escalation_ladder;
    let increasing = ladder.windows(2).all(|pair| pair[0] < pair[1]);
    if ladder.is_empty() || !increasing || ladder[0] < manifest.tier.first_look_floor() {
        return Err(Refusal::InvalidLadder {
            ladder: ladder.clone(),
        });
    }

    if !catalogs
        .iter()
        .any(|catalog| catalog.path == manifest.primary_catalog)
    {
        return Err(Refusal::UnknownPrimaryCatalog {
            catalog: manifest.primary_catalog.clone(),
        });
    }

    for observation in &campaign.observations {
        if !observation.ok
            || observation.wall_s <= 0.0
            || observation.user_s < 0.0
            || observation.peak_rss_kb <= 0.0
            || !observation.wall_s.is_finite()
        {
            return Err(Refusal::FailedRun {
                catalog: observation.catalog.clone(),
                block: observation.block,
            });
        }
    }

    for (catalog, blocks) in grouped {
        let mut per_arm: BTreeMap<ArmId, BTreeSet<&str>> = BTreeMap::new();
        let mut outputs: BTreeSet<&str> = BTreeSet::new();
        let mut inputs: BTreeSet<&str> = BTreeSet::new();
        for observation in blocks.values().flatten() {
            per_arm
                .entry(observation.arm)
                .or_default()
                .insert(observation.exec_fingerprint.as_str());
            outputs.insert(observation.output_digest.as_str());
            inputs.insert(observation.input_fingerprint.as_str());
        }
        if inputs.len() > 1 {
            return Err(Refusal::InputFingerprintDiffers {
                catalog: catalog.clone(),
            });
        }
        for (arm, fingerprints) in &per_arm {
            if fingerprints.len() > 1 {
                return Err(Refusal::ExecFingerprintDiffers {
                    catalog: catalog.clone(),
                    arm: *arm,
                });
            }
        }
        if outputs.len() > 1 {
            return Err(Refusal::OutputParityBroken {
                catalog: catalog.clone(),
                digests: outputs.len(),
            });
        }

        for (index, observations) in blocks {
            let arms: Vec<ArmId> = {
                let mut ordered: Vec<&Observation> = observations.clone();
                ordered.sort_by_key(|observation| observation.order);
                ordered.iter().map(|o| o.arm).collect()
            };
            let balanced = matches!(
                arms.as_slice(),
                [ArmId::A, ArmId::B, ArmId::B, ArmId::A]
                    | [ArmId::B, ArmId::A, ArmId::A, ArmId::B]
                    | [ArmId::A, ArmId::B]
                    | [ArmId::B, ArmId::A]
            );
            if !balanced {
                return Err(Refusal::UnbalancedArms {
                    catalog: catalog.clone(),
                    block: *index,
                });
            }
        }
    }

    for catalog in catalogs {
        let Some(blocks) = grouped.get(&catalog.path) else {
            return Err(Refusal::CatalogNotMeasured {
                catalog: catalog.path.clone(),
            });
        };
        let required = required_coverage(manifest, catalog);
        let full_blocks = blocks
            .values()
            .filter(|observations| observations.len() == 4)
            .count();
        let units = match required {
            Coverage::Blocks(_) => full_blocks,
            Coverage::ScreenPair => blocks.len(),
        };
        if units < required.units() {
            return Err(Refusal::CoverageShort {
                catalog: catalog.path.clone(),
                required: required.units(),
                found: units,
            });
        }
    }

    if manifest.tier == Tier::One {
        let measured: BTreeSet<&str> = campaign
            .observations
            .iter()
            .filter_map(|observation| observation.mode.as_deref())
            .collect();
        for mode in &manifest.modes {
            if !measured.contains(mode.as_str()) {
                return Err(Refusal::ModeNotMeasured { mode: mode.clone() });
            }
        }
    }

    Ok(())
}

fn blocks_for(observations: &BTreeMap<usize, Vec<&Observation>>, metric: Metric) -> Vec<Block> {
    let promoted = observations.values().any(|runs| runs.len() >= 4)
        && observations.values().any(|runs| runs.len() == 2);
    let mut blocks = Vec::new();
    for group in observations.values() {
        let mut ordered: Vec<&Observation> = group.clone();
        ordered.sort_by_key(|observation| observation.order);
        let a: Vec<f64> = ordered
            .iter()
            .filter(|observation| observation.arm == ArmId::A)
            .map(|observation| observation.metric(metric))
            .collect();
        let b: Vec<f64> = ordered
            .iter()
            .filter(|observation| observation.arm == ArmId::B)
            .map(|observation| observation.metric(metric))
            .collect();
        // Promoted catalogs exclude the initial two-run screen pair from block estimates.
        if promoted && ordered.len() < 4 {
            continue;
        }
        match (a.as_slice(), b.as_slice()) {
            ([a0, a1], [b0, b1]) => blocks.push(Block {
                a: [*a0, *a1],
                b: [*b0, *b1],
            }),
            // Duplicate the single screen pair into both slots so mean(B) / mean(A) equals b0 / a0.
            ([a0], [b0]) => blocks.push(Block {
                a: [*a0, *a0],
                b: [*b0, *b0],
            }),
            _ => {}
        }
    }
    blocks
}

/// Estimate primary wall time for a fixed A/A plan; reject mixed binaries and oversampling.
///
/// # Errors
///
/// Returns [`Refusal`] for an invalid seal, plan, observation, or output mismatch.
pub fn calibration_effect(campaign: &Campaign) -> Result<crate::stats::Effect, Refusal> {
    let manifest = &campaign.manifest;
    let mut grouped: BTreeMap<String, BTreeMap<usize, Vec<&Observation>>> = BTreeMap::new();
    for observation in &campaign.observations {
        grouped
            .entry(observation.catalog.clone())
            .or_default()
            .entry(observation.block)
            .or_default()
            .push(observation);
    }
    check_refusals(campaign, &grouped)?;
    let tolerance = manifest
        .calibration_wall_tolerance_pct
        .ok_or(Refusal::InvalidCalibration)?;
    if !tolerance.is_finite()
        || tolerance <= 0.0
        || tolerance >= 100.0
        || manifest.escalation_ladder.len() != 1
        || manifest.escalation_ladder[0] < 3
        || manifest.catalogs.len() != 1
        || manifest.primary_metric != Metric::Wall
        || manifest.arms.a.binary_digest != manifest.arms.b.binary_digest
        || campaign.observations.len() != manifest.escalation_ladder[0].saturating_mul(4)
        || grouped.len() != 1
    {
        return Err(Refusal::InvalidCalibration);
    }
    let observations = grouped
        .get(&manifest.primary_catalog)
        .ok_or(Refusal::InvalidCalibration)?;
    paired_effect(&blocks_for(observations, Metric::Wall), 1)
        .map_err(|_| Refusal::InvalidCalibration)
}

/// Validates `campaign` and computes its [`Adjudication`].
///
/// # Errors
///
/// Returns [`Refusal`] when manifest, seal, coverage, parity, or calibration preconditions fail.
pub fn adjudicate(campaign: &Campaign) -> Result<Adjudication, Refusal> {
    if campaign.manifest.calibration_wall_tolerance_pct.is_some() {
        return Err(Refusal::InvalidCalibration);
    }
    let manifest = &campaign.manifest;

    let mut grouped: BTreeMap<String, BTreeMap<usize, Vec<&Observation>>> = BTreeMap::new();
    for observation in &campaign.observations {
        grouped
            .entry(observation.catalog.clone())
            .or_default()
            .entry(observation.block)
            .or_default()
            .push(observation);
    }

    check_refusals(campaign, &grouped)?;

    let looks = manifest.escalation_ladder.len();
    let decisions = campaign.decisions();
    let primary_metric = campaign.effective_primary_metric();
    let built = build_streams(manifest, &grouped, decisions, primary_metric, None)?;
    let streams = built.streams;

    let primary_blocks = streams
        .iter()
        .find(|stream| {
            stream.catalog == manifest.primary_catalog && stream.metric == primary_metric
        })
        .map_or(0, |stream| stream.effect.blocks);
    let look = manifest
        .escalation_ladder
        .iter()
        .filter(|rung| **rung <= primary_blocks)
        .count()
        .max(1);

    let mut verdict = decide(manifest, primary_metric, &streams, look, looks);
    if verdict == Verdict::Win
        && let Some(unblocked_by) = cleared_by_escalation(
            manifest,
            &grouped,
            decisions,
            primary_metric,
            look,
            &streams,
        )?
    {
        verdict = Verdict::WinPendingConfirmation { unblocked_by };
    }

    let target_met = manifest.target.as_ref().map(|target| {
        let levels: Vec<f64> = campaign
            .observations
            .iter()
            .filter(|observation| {
                observation.catalog == target.catalog && observation.arm == ArmId::B
            })
            .map(|observation| observation.metric(target.metric))
            .collect();
        let count = u32::try_from(levels.len()).unwrap_or(u32::MAX);
        count > 0 && levels.iter().sum::<f64>() / f64::from(count) < target.below
    });

    let externally_paced = externally_paced(&streams);

    Ok(Adjudication {
        calibration: if manifest.calibration.is_some() {
            crate::calibration::CalibrationAssessment::NotChecked
        } else {
            crate::calibration::CalibrationAssessment::Missing
        },
        verdict,
        streams,
        aggregate: geometric_mean(&built.aggregate_ratios),
        aggregate_includes_screens: built.aggregate_includes_screens,
        look,
        looks,
        decisions,
        primary_metric,
        target_met,
        externally_paced,
    })
}

struct BuiltStreams {
    streams: Vec<Stream>,
    aggregate_ratios: Vec<f64>,
    aggregate_includes_screens: bool,
}

/// Builds streams from blocks with index `< block_limit`, or all blocks when `None`.
fn build_streams(
    manifest: &Manifest,
    grouped: &BTreeMap<String, BTreeMap<usize, Vec<&Observation>>>,
    decisions: usize,
    primary_metric: Metric,
    block_limit: Option<usize>,
) -> Result<BuiltStreams, Refusal> {
    let mut streams = Vec::new();
    let mut aggregate_ratios = Vec::new();
    let mut aggregate_includes_screens = false;

    for catalog in &manifest.catalogs {
        let Some(observations) = grouped.get(&catalog.path) else {
            continue;
        };
        let observations: BTreeMap<usize, Vec<&Observation>> = observations
            .iter()
            .filter(|(block, _)| block_limit.is_none_or(|limit| **block < limit))
            .map(|(block, runs)| (*block, runs.clone()))
            .collect();
        if observations.is_empty() {
            continue;
        }
        for metric in Metric::VERDICT_BEARING {
            let blocks = blocks_for(&observations, metric);
            let effect = match paired_effect(&blocks, decisions) {
                Ok(effect) => effect,
                Err(EstimateError::NoBlocks) => continue,
                Err(EstimateError::NonPositiveMeasurement) => {
                    return Err(Refusal::FailedRun {
                        catalog: catalog.path.clone(),
                        block: 0,
                    });
                }
            };

            let ceiling = 1.0
                + manifest
                    .guardrail_ceilings_pct
                    .get(&metric)
                    .copied()
                    .unwrap_or(f64::INFINITY)
                    / 100.0;

            let outcome = if effect.is_screen() {
                if effect.ratio > ceiling {
                    StreamOutcome::EscalateGuardrail
                } else {
                    StreamOutcome::Screened
                }
            } else if effect.low >= ceiling {
                StreamOutcome::RejectGuardrail
            } else if effect.high > ceiling {
                StreamOutcome::UnresolvedGuardrail
            } else {
                StreamOutcome::Within
            };

            if metric == primary_metric && catalog.role == Role::Substantive {
                aggregate_ratios.push(effect.ratio);
                aggregate_includes_screens |= effect.is_screen();
            }

            streams.push(Stream {
                catalog: catalog.path.clone(),
                metric,
                effect,
                outcome,
            });
        }
    }

    Ok(BuiltStreams {
        streams,
        aggregate_ratios,
        aggregate_includes_screens,
    })
}

/// Returns the first non-primary guardrail that blocked at an earlier ladder rung and cleared at
/// the current look, detected by replaying each earlier rung.
fn cleared_by_escalation(
    manifest: &Manifest,
    grouped: &BTreeMap<String, BTreeMap<usize, Vec<&Observation>>>,
    decisions: usize,
    primary_metric: Metric,
    look: usize,
    current: &[Stream],
) -> Result<Option<String>, Refusal> {
    let blocked = |outcome: StreamOutcome| {
        matches!(
            outcome,
            StreamOutcome::RejectGuardrail
                | StreamOutcome::UnresolvedGuardrail
                | StreamOutcome::EscalateGuardrail
        )
    };
    for rung in manifest
        .escalation_ladder
        .iter()
        .take(look.saturating_sub(1))
    {
        let earlier = build_streams(manifest, grouped, decisions, primary_metric, Some(*rung))?;
        for stream in &earlier.streams {
            let is_primary_decision = stream.catalog == manifest.primary_catalog
                && stream.metric == manifest.primary_metric;
            if is_primary_decision || !blocked(stream.outcome) {
                continue;
            }
            let cleared = current
                .iter()
                .find(|now| now.catalog == stream.catalog && now.metric == stream.metric)
                .is_some_and(|now| !blocked(now.outcome));
            if cleared {
                return Ok(Some(format!(
                    "{} on {}",
                    stream.catalog,
                    stream.metric.name()
                )));
            }
        }
    }
    Ok(None)
}

fn decide(
    manifest: &Manifest,
    primary_metric: Metric,
    streams: &[Stream],
    look: usize,
    looks: usize,
) -> Verdict {
    let exhausted = look >= looks;
    for stream in streams {
        if stream.outcome == StreamOutcome::RejectGuardrail {
            return Verdict::RejectGuardrail {
                catalog: stream.catalog.clone(),
                metric: stream.metric,
            };
        }
    }
    for stream in streams {
        if stream.outcome == StreamOutcome::UnresolvedGuardrail {
            return if exhausted {
                Verdict::InconclusiveExhausted
            } else {
                Verdict::UnresolvedGuardrail {
                    catalog: stream.catalog.clone(),
                    metric: stream.metric,
                }
            };
        }
    }

    // Screen promotion remains available regardless of the primary catalog's ladder rung.
    for stream in streams {
        if stream.outcome == StreamOutcome::EscalateGuardrail {
            return Verdict::EscalateGuardrail {
                catalog: stream.catalog.clone(),
                metric: stream.metric,
            };
        }
    }

    let Some(primary) = streams.iter().find(|stream| {
        stream.catalog == manifest.primary_catalog && stream.metric == primary_metric
    }) else {
        return Verdict::Inconclusive;
    };

    if manifest.tier == Tier::One {
        let bar = 1.0 - manifest.tier.decisive_improvement().unwrap_or(0.0);
        return if primary.effect.ratio <= bar {
            Verdict::Win
        } else {
            Verdict::NotDecisive
        };
    }

    let minimum = 1.0 - manifest.minimum_useful_effect_pct / 100.0;
    if primary.effect.high <= minimum {
        Verdict::Win
    } else if primary.effect.low >= 1.0 {
        Verdict::RevertPrimaryRegressed
    } else if primary.effect.low > minimum && primary.effect.high < 1.0 {
        Verdict::RevertBelowMinimum
    } else if exhausted {
        Verdict::InconclusiveExhausted
    } else {
        Verdict::Inconclusive
    }
}

#[cfg(test)]
pub(crate) mod tests;
