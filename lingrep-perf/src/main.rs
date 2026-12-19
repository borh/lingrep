//! CLI entry point for `lingrep-perf`.
//!
//! Subcommands that link `lingrep-core` (`work`, `declare`, `record`, `digest`,
//! `digest-stream`) require building with `--features screen`.

#[cfg(all(feature = "screen", not(target_env = "msvc")))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

use clap::{Parser, Subcommand};
use lingrep_perf::campaign::{ArmId, Bound, LadderRung, Metric, Tier};

#[derive(Debug, Parser)]
#[command(
    name = "lingrep-perf",
    about = "Performance campaign tooling for lingrep",
    long_about = "Tooling for running performance campaigns. `work` screens counted execution \
                  work to distinguish work-count changes from cost-per-unit changes before \
                  running timing campaigns."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Estimate a ratio and 95% interval from fixed ABBA blocks [a0, a1, b0, b1].
    Estimate { file: std::path::PathBuf },
    /// Report counted execution work for every tracked catalog.
    Work {
        /// Screen one catalog only, by repository-relative path.
        #[arg(long, value_name = "PATH", conflicts_with = "all")]
        catalog: Option<String>,
        /// Screen every discovered .lx file, not only the campaign suite.
        #[arg(long)]
        all: bool,
        /// Emit JSON rather than a table. Save it to compare against later.
        #[arg(long)]
        json: bool,
        /// Compare against a JSON report saved earlier.
        #[arg(long, value_name = "FILE", conflicts_with = "json")]
        baseline: Option<std::path::PathBuf>,
    },
    /// Declare a campaign by sealing its manifest into a new campaign file.
    ///
    /// Requires the `screen` feature because the guardrail suite comes from `lingrep-core`.
    Declare(Box<DeclareArgs>),
    /// Append one measured run to a campaign file.
    ///
    /// Rejects runs incomparable with existing observations: a rebuilt arm, a
    /// different machine, or a catalog outside the suite.
    Record(Box<RecordArgs>),
    /// Print the `blake3:` digest of a file.
    Digest {
        #[arg(value_name = "FILE")]
        file: std::path::PathBuf,
    },
    /// Read JSONL on stdin and print its normalized `blake3:` digest.
    ///
    /// Drains stdin even after a parse error so the upstream writer does not receive `EPIPE`.
    /// Requires the `screen` feature.
    DigestStream,
    /// Print remaining required runs as TSV: catalog path, required coverage and blocks recorded.
    Plan {
        #[arg(long, value_name = "FILE")]
        campaign: std::path::PathBuf,
        /// Print only catalogs with remaining required runs.
        #[arg(long)]
        outstanding: bool,
    },
    /// Print the sealed command for one catalog, one argument per line.
    Template {
        #[arg(long, value_name = "FILE")]
        campaign: std::path::PathBuf,
        /// The catalog under measurement, by repository-relative path.
        #[arg(long, value_name = "PATH")]
        catalog: String,
    },
    /// Append a post-hoc primary-metric selection to a campaign file.
    ///
    /// Appends to the unsealed `selections` log without changing the manifest seal or alpha budget.
    Reselect {
        #[arg(long, value_name = "FILE")]
        campaign: std::path::PathBuf,
        #[arg(long, value_name = "METRIC")]
        primary_metric: Metric,
        /// Non-blank rationale for changing the primary metric.
        #[arg(long, value_name = "TEXT")]
        reason: String,
    },
    /// Adjudicate a campaign file and render its results document.
    ///
    /// Requires no dictionary, corpus, or `screen` feature.
    Adjudicate {
        /// The campaign JSON to read.
        #[arg(long, value_name = "FILE")]
        campaign: std::path::PathBuf,
        /// Print the optimization verdict and calibration status only.
        #[arg(long)]
        verdict_only: bool,
    },
}

#[derive(Debug, clap::Args)]
struct DeclareArgs {
    /// Output path for the campaign file; fails if the file already exists.
    #[arg(long, value_name = "FILE")]
    out: std::path::PathBuf,
    /// A short slug, used as the results document's title.
    #[arg(long, value_name = "NAME")]
    campaign: String,
    /// Evidence tier.
    #[arg(long)]
    tier: Tier,
    /// Dominant bottleneck bound identified from a profile before the change.
    #[arg(long, value_name = "BOUND")]
    bound: Bound,
    /// Secondary bottleneck bound expected next.
    #[arg(long, value_name = "BOUND")]
    runner_up_bound: Option<Bound>,
    /// Profile measurements identifying the declared bound.
    #[arg(long, value_name = "TEXT")]
    profile_evidence: String,
    /// Leverage-ladder rung occupied by the change.
    #[arg(long, value_name = "RUNG")]
    ladder_rung: LadderRung,
    /// Repository-relative path of the primary catalog.
    #[arg(long, value_name = "PATH")]
    primary_catalog: String,
    /// Primary metric evaluated for the campaign verdict.
    #[arg(long, value_name = "METRIC", default_value = "wall")]
    primary_metric: Metric,
    /// Runtime regime affected by the change (repeatable); matching catalogs require paired blocks.
    #[arg(long = "affected-regime", value_name = "TAG")]
    affected_regimes: Vec<String>,
    /// A supported mode this campaign measures. Tier 1 requires one pair each.
    #[arg(long = "mode", value_name = "NAME")]
    modes: Vec<String>,
    /// Minimum percentage improvement required for a Win verdict.
    #[arg(long, value_name = "PCT", default_value_t = 1.0)]
    minimum_useful_effect_pct: f64,
    /// A guardrail ceiling, as `metric=pct`. Repeat to override one.
    #[arg(long = "guardrail", value_name = "METRIC=PCT", value_parser = parse_guardrail)]
    guardrails: Vec<(Metric, f64)>,
    /// Block counts to escalate through. Defaults to the tier's ladder.
    #[arg(long, value_name = "N", value_delimiter = ',')]
    ladder: Vec<usize>,
    /// A/A wall acceptance band in percent; requires one fixed --ladder value.
    #[arg(long, value_name = "PCT", requires = "ladder")]
    calibration_wall_tolerance_pct: Option<f64>,
    /// Untimed executions per arm before each run or resume.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    warmup_runs_per_arm: u32,
    /// CPU affinity for every warm-up and measured run; empty means unpinned.
    #[arg(long, default_value = "")]
    affinity: String,
    /// Local A/A evidence to seal into the comparison reference.
    #[arg(long, conflicts_with = "calibration_wall_tolerance_pct")]
    calibration: Option<std::path::PathBuf>,
    /// Catalog path for an absolute stopping target.
    #[arg(long, value_name = "PATH", requires = "target_below")]
    target_catalog: Option<String>,
    #[arg(long, value_name = "METRIC", default_value = "wall")]
    target_metric: Metric,
    #[arg(long, value_name = "VALUE", requires = "target_catalog")]
    target_below: Option<f64>,
    /// Cargo profile used to compile the arms (`lto` and `codegen-units` are read from `Cargo.toml`).
    #[arg(long, value_name = "NAME", default_value = "release")]
    build_profile: String,
    /// Direct workload file rehashed before each run (repeatable).
    #[arg(long = "workload-file", value_name = "PATH")]
    workload_files: Vec<String>,
    /// Prepared V1 corpus artifact authenticated via its manifest identity before each run (repeatable).
    #[arg(long = "workload-artifact", value_name = "PATH")]
    workload_artifacts: Vec<String>,
    /// Default prepared artifact substituted for `{corpus}`.
    #[arg(long, value_name = "PATH")]
    default_corpus: Option<String>,
    /// Override the prepared artifact for one catalog. Repeat as
    /// `CATALOG=PATH`; requires `--default-corpus`.
    #[arg(
        long = "catalog-corpus",
        value_name = "CATALOG=PATH",
        requires = "default_corpus",
        value_parser = parse_catalog_corpus
    )]
    catalog_corpora: Vec<(String, String)>,
    #[arg(long, value_name = "PATH")]
    arm_a: std::path::PathBuf,
    #[arg(long, value_name = "COMMIT", default_value = "unknown")]
    arm_a_commit: String,
    #[arg(long, value_name = "LABEL", default_value = "baseline")]
    arm_a_label: String,
    #[arg(long, value_name = "PATH")]
    arm_b: std::path::PathBuf,
    #[arg(long, value_name = "COMMIT", default_value = "unknown")]
    arm_b_commit: String,
    #[arg(long, value_name = "LABEL", default_value = "candidate")]
    arm_b_label: String,
    /// Sealed worker pool size used for all runs and occupancy calculation.
    #[arg(long, value_name = "N")]
    workers: Option<u32>,
    /// Pipe output through `digest-stream` instead of writing it to a file; this sealed choice adds a hashing consumer to each measured run.
    #[arg(long)]
    stream_output: bool,
    /// Sealed command template after `--`, using `{catalog}` and optionally `{corpus}` placeholders.
    #[arg(last = true, value_name = "ARGV")]
    command_template: Vec<String>,
}

#[derive(Debug, clap::Args)]
struct RecordArgs {
    #[arg(long, value_name = "FILE")]
    campaign: std::path::PathBuf,
    #[arg(long, value_name = "PATH")]
    catalog: String,
    #[arg(long)]
    arm: ArmId,
    #[arg(long)]
    block: usize,
    /// Position within the block: 0..4 for a block, 0..2 for a screen pair.
    #[arg(long)]
    order: usize,
    #[arg(long, value_name = "NAME")]
    mode: Option<String>,
    /// The run exited non-zero. Recorded, and rejected at adjudication.
    #[arg(long)]
    failed: bool,
    #[arg(long, value_name = "SECONDS")]
    wall: f64,
    #[arg(long, value_name = "SECONDS")]
    user: f64,
    #[arg(long, value_name = "SECONDS")]
    sys: f64,
    #[arg(long, value_name = "KB")]
    peak_rss_kb: f64,
    /// Arm executable path, rehashed before recording.
    #[arg(long, value_name = "PATH")]
    binary: std::path::PathBuf,
    /// JSONL output file to normalize and hash; use `--output-digest` for streamed runs.
    #[arg(long, value_name = "FILE", required_unless_present = "output_digest")]
    output: Option<std::path::PathBuf>,
    /// Normalized `blake3:` output digest from `lingrep-perf digest-stream`.
    #[arg(long, value_name = "DIGEST", conflicts_with = "output")]
    output_digest: Option<String>,
    /// File input to rehash (repeatable); prepared V1 artifacts are verified separately via their manifest.
    #[arg(long = "input", value_name = "PATH")]
    inputs: Vec<std::path::PathBuf>,
    /// An allowlisted environment entry, as `NAME=VALUE`. Repeat.
    #[arg(long = "env", value_name = "NAME=VALUE")]
    env: Vec<String>,
    #[arg(long, value_name = "CPUS", default_value = "")]
    affinity: String,
    #[arg(long)]
    workers: Option<u32>,
    /// Command arguments executed for the run, after `--`.
    #[arg(last = true, value_name = "ARGV")]
    argv: Vec<String>,
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Estimate { file } => run_estimate(&file),
        Command::Work {
            catalog,
            all,
            json,
            baseline,
        } => run_work(catalog, all, json, baseline.as_deref()),
        Command::Plan {
            campaign,
            outstanding,
        } => run_plan(&campaign, outstanding),
        Command::Template { campaign, catalog } => run_template(&campaign, &catalog),
        Command::Reselect {
            campaign,
            primary_metric,
            reason,
        } => run_reselect(&campaign, primary_metric, &reason),
        Command::Digest { file } => run_digest(&file),
        Command::DigestStream => run_digest_stream(),
        Command::Declare(args) => run_declare(&args),
        Command::Record(args) => run_record(&args),
        Command::Adjudicate {
            campaign,
            verdict_only,
        } => run_adjudicate(&campaign, verdict_only),
    }
}

fn run_estimate(path: &std::path::Path) -> std::process::ExitCode {
    let result = (|| -> Result<_, String> {
        let source = std::fs::read(path).map_err(|error| error.to_string())?;
        let values: Vec<[f64; 4]> =
            serde_json::from_slice(&source).map_err(|error| error.to_string())?;
        if values.len() < 2 {
            return Err("at least two balanced blocks are required".into());
        }
        let blocks: Vec<_> = values
            .into_iter()
            .map(|[a0, a1, b0, b1]| lingrep_perf::stats::Block {
                a: [a0, a1],
                b: [b0, b1],
            })
            .collect();
        lingrep_perf::stats::paired_effect(&blocks, 1)
            .map_err(|error| format!("invalid block measurements: {error:?}"))
    })();
    match result {
        Ok(effect) => {
            println!(
                "{}",
                serde_json::json!({
                    "ratio": effect.ratio, "low": effect.low,
                    "high": effect.high, "blocks": effect.blocks
                })
            );
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("lingrep-perf: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run_template(path: &std::path::Path, catalog: &str) -> std::process::ExitCode {
    let campaign = match read_campaign(path) {
        Ok(campaign) => campaign,
        Err(code) => return code,
    };
    if let Err(error) = campaign.verify_seal() {
        eprintln!("lingrep-perf: {error}");
        return std::process::ExitCode::from(2);
    }
    let argv = match campaign.manifest.expected_argv(catalog) {
        Ok(Some(argv)) => argv,
        Ok(None) => {
            eprintln!(
                "lingrep-perf: {} has no sealed command_template",
                path.display()
            );
            return std::process::ExitCode::FAILURE;
        }
        Err(error) => {
            eprintln!("lingrep-perf: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    for argument in argv {
        println!("{argument}");
    }
    std::process::ExitCode::SUCCESS
}

fn run_reselect(path: &std::path::Path, metric: Metric, reason: &str) -> std::process::ExitCode {
    let mut campaign = match read_campaign(path) {
        Ok(campaign) => campaign,
        Err(code) => return code,
    };
    let was = campaign.effective_primary_metric();
    if let Err(error) = lingrep_perf::campaign::reselect(&mut campaign, metric, reason) {
        eprintln!("lingrep-perf: {error}");
        return std::process::ExitCode::FAILURE;
    }
    if let Err(error) = lingrep_perf::campaign::write(path, &campaign) {
        eprintln!("lingrep-perf: writing {} failed: {error}", path.display());
        return std::process::ExitCode::FAILURE;
    }
    println!(
        "{} -> {}: {reason}",
        was.name(),
        campaign.effective_primary_metric().name()
    );
    std::process::ExitCode::SUCCESS
}

fn run_plan(path: &std::path::Path, outstanding_only: bool) -> std::process::ExitCode {
    let campaign = match read_campaign(path) {
        Ok(campaign) => campaign,
        Err(code) => return code,
    };
    let rows = match lingrep_perf::plan::plan(&campaign) {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("lingrep-perf: planning rejected: {error}");
            return std::process::ExitCode::from(2);
        }
    };
    // Emit on stderr so stdout remains a 9-column TSV for scripts/perf_campaign.sh.
    if let Some(estimate) = lingrep_perf::campaign::wall_planning_estimate(&campaign) {
        eprintln!("lingrep-perf: {estimate}");
    }
    for row in rows {
        if outstanding_only && !row.outstanding() {
            continue;
        }
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            row.catalog,
            row.kind,
            row.required,
            row.complete,
            row.partial_runs,
            row.next_block,
            row.next_order,
            row.next_width,
            row.reason
        );
    }
    std::process::ExitCode::SUCCESS
}

fn read_campaign(
    path: &std::path::Path,
) -> Result<lingrep_perf::campaign::Campaign, std::process::ExitCode> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        eprintln!("lingrep-perf: {} is unreadable: {error}", path.display());
        std::process::ExitCode::FAILURE
    })?;
    serde_json::from_str(&text).map_err(|error| {
        eprintln!(
            "lingrep-perf: {} is not a campaign: {error}",
            path.display()
        );
        std::process::ExitCode::FAILURE
    })
}

fn run_adjudicate(path: &std::path::Path, verdict_only: bool) -> std::process::ExitCode {
    use lingrep_perf::campaign::adjudicate;

    let campaign = match read_campaign(path) {
        Ok(campaign) => campaign,
        Err(code) => return code,
    };

    if let Some(tolerance) = campaign.manifest.calibration_wall_tolerance_pct {
        return match lingrep_perf::campaign::calibration_effect(&campaign) {
            Ok(effect) => {
                let low = 1.0 - tolerance / 100.0;
                let high = 1.0 + tolerance / 100.0;
                let qualified = effect.low >= low && effect.high <= high;
                println!(
                    "{}",
                    serde_json::json!({
                        "calibration": if qualified { "qualified" } else { "not-qualified" },
                        "blocks": effect.blocks, "ratio": effect.ratio, "low": effect.low,
                        "high": effect.high, "acceptable_interval": [low, high]
                    })
                );
                if qualified {
                    std::process::ExitCode::SUCCESS
                } else {
                    std::process::ExitCode::FAILURE
                }
            }
            Err(error) => {
                eprintln!("lingrep-perf: calibration rejected: {error}");
                std::process::ExitCode::from(2)
            }
        };
    }
    match adjudicate(&campaign) {
        Err(error) => {
            eprintln!("lingrep-perf: adjudication rejected: {error}");
            std::process::ExitCode::from(2)
        }
        Ok(mut adjudication) => {
            adjudication.calibration = lingrep_perf::calibration::assess(&campaign);
            if verdict_only {
                println!(
                    "{:?}; calibration: {}",
                    adjudication.verdict, adjudication.calibration
                );
            } else {
                print!("{}", lingrep_perf::report::render(&campaign, &adjudication));
            }
            std::process::ExitCode::SUCCESS
        }
    }
}

fn parse_guardrail(entry: &str) -> Result<(Metric, f64), String> {
    use clap::ValueEnum as _;
    let (metric, ceiling) = entry
        .split_once('=')
        .ok_or_else(|| format!("{entry} is not `metric=pct`"))?;
    let metric = Metric::from_str(metric, false).map_err(|_| {
        let names = Metric::value_variants()
            .iter()
            .filter_map(clap::ValueEnum::to_possible_value)
            .map(|value| value.get_name().to_owned())
            .collect::<Vec<_>>();
        format!("{metric} is not one of {}", names.join(", "))
    })?;
    let ceiling = ceiling
        .parse()
        .map_err(|_| format!("{ceiling} is not a number"))?;
    Ok((metric, ceiling))
}

fn parse_catalog_corpus(entry: &str) -> Result<(String, String), String> {
    match entry.split_once('=') {
        Some((catalog, corpus)) if !catalog.is_empty() && !corpus.is_empty() => {
            Ok((catalog.to_owned(), corpus.to_owned()))
        }
        Some(_) => Err(format!("{entry:?} must have a nonempty catalog and path")),
        None => Err(format!("{entry:?} is not `CATALOG=PATH`")),
    }
}

#[cfg(feature = "screen")]
fn build_declaration(
    args: &DeclareArgs,
) -> Result<
    (
        lingrep_perf::orchestrate::Declaration,
        std::collections::BTreeMap<String, String>,
    ),
    String,
> {
    use lingrep_perf::campaign::{Arms, OutputCapture, Target, TemplateArg, WorkloadKind};
    use lingrep_perf::orchestrate::{arm, known_regimes, read_build_profile};
    use std::collections::{BTreeMap, BTreeSet};

    let tier = args.tier;
    let primary_metric = args.primary_metric;
    if let Some(tolerance) = args.calibration_wall_tolerance_pct
        && (!tolerance.is_finite()
            || tolerance <= 0.0
            || tolerance >= 100.0
            || args.ladder.len() != 1
            || args.ladder[0] < 3)
    {
        return Err("calibration requires a finite tolerance between 0 and 100 and one fixed --ladder value of at least 3".to_owned());
    }

    let mut command_template = Vec::with_capacity(args.command_template.len());
    for token in &args.command_template {
        command_template.push(TemplateArg::parse(token).map_err(|error| format!("--: {error}"))?);
    }

    let known = known_regimes();
    let mut affected_regimes = BTreeSet::new();
    for regime in &args.affected_regimes {
        if !known.contains(regime) {
            return Err(format!(
                "--affected-regime: {regime} is not a runtime regime. The suite exercises: {}",
                known.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        affected_regimes.insert(regime.clone());
    }

    let guardrail_ceilings_pct: BTreeMap<Metric, f64> = [
        (Metric::Wall, 2.0),
        (Metric::User, 2.0),
        (Metric::PeakRss, 5.0),
    ]
    .into_iter()
    .chain(args.guardrails.iter().copied())
    .collect();

    let target = match (&args.target_catalog, args.target_below) {
        (Some(catalog), Some(below)) => Some(Target {
            catalog: catalog.clone(),
            metric: args.target_metric,
            below,
        }),
        _ => None,
    };

    let mut workload = Vec::new();
    for path in &args.workload_files {
        workload.push(
            lingrep_perf::orchestrate::workload_input(path, WorkloadKind::File)
                .map_err(|error| error.to_string())?,
        );
    }
    for path in &args.workload_artifacts {
        workload.push(
            lingrep_perf::orchestrate::workload_input(path, WorkloadKind::PreparedArtifact)
                .map_err(|error| error.to_string())?,
        );
    }
    if workload.is_empty() {
        return Err(
            "a campaign must declare what it measures over: --workload-file or \
             --workload-artifact"
                .to_owned(),
        );
    }

    let mut catalog_corpora = BTreeMap::new();
    if let Some(default) = &args.default_corpus {
        for catalog in lingrep_perf::orchestrate::campaign_catalogs() {
            catalog_corpora.insert(catalog.path, default.clone());
        }
        let mut overridden = BTreeSet::new();
        for (catalog, corpus) in &args.catalog_corpora {
            if !overridden.insert(catalog.clone()) {
                return Err(format!(
                    "--catalog-corpus: {catalog} is overridden more than once"
                ));
            }
            if !catalog_corpora.contains_key(catalog) {
                return Err(format!(
                    "--catalog-corpus: {catalog} is not in this campaign's suite"
                ));
            }
            catalog_corpora.insert(catalog.clone(), corpus.clone());
        }
    }

    let root = lingrep_core::testing::catalogs::repository_root();
    Ok((
        lingrep_perf::orchestrate::Declaration {
            campaign: args.campaign.clone(),
            tier,
            bound: args.bound,
            runner_up_bound: args.runner_up_bound,
            profile_evidence: args.profile_evidence.clone(),
            ladder_rung: args.ladder_rung,
            target,
            primary_catalog: args.primary_catalog.clone(),
            primary_metric,
            affected_regimes,
            modes: args.modes.clone(),
            minimum_useful_effect_pct: args.minimum_useful_effect_pct,
            guardrail_ceilings_pct,
            escalation_ladder: if args.ladder.is_empty() {
                tier.default_ladder()
            } else {
                args.ladder.clone()
            },
            calibration_wall_tolerance_pct: args.calibration_wall_tolerance_pct,
            warmup_runs_per_arm: args.warmup_runs_per_arm,
            affinity: args.affinity.clone(),
            calibration: args
                .calibration
                .as_deref()
                .map(lingrep_perf::calibration::CalibrationReference::from_file)
                .transpose()?,
            build: read_build_profile(&root, &args.build_profile).map_err(|e| e.to_string())?,
            workload,
            command_template,
            workers: args.workers,
            output_capture: if args.stream_output {
                OutputCapture::Stream
            } else {
                OutputCapture::File
            },
            arms: Arms {
                a: arm(&args.arm_a_label, &args.arm_a_commit, &args.arm_a)
                    .map_err(|e| e.to_string())?,
                b: arm(&args.arm_b_label, &args.arm_b_commit, &args.arm_b)
                    .map_err(|e| e.to_string())?,
            },
        },
        catalog_corpora,
    ))
}

#[cfg(feature = "screen")]
fn run_digest(file: &std::path::Path) -> std::process::ExitCode {
    match lingrep_perf::orchestrate::digest_file(file) {
        Ok(digest) => {
            println!("{digest}");
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("lingrep-perf: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(feature = "screen")]
fn run_declare(args: &DeclareArgs) -> std::process::ExitCode {
    use lingrep_perf::campaign::Role;

    if args.out.exists() {
        eprintln!(
            "lingrep-perf: {} already exists. A manifest is written once; delete it explicitly \
             to start over.",
            args.out.display()
        );
        return std::process::ExitCode::FAILURE;
    }

    let (declaration, catalog_corpora) = match build_declaration(args) {
        Ok(declaration) => declaration,
        Err(error) => {
            eprintln!("lingrep-perf: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let campaign =
        match lingrep_perf::orchestrate::declare_with_catalog_corpora(declaration, catalog_corpora)
        {
            Ok(campaign) => campaign,
            Err(error) => {
                eprintln!("lingrep-perf: {error}");
                return std::process::ExitCode::FAILURE;
            }
        };
    let written = serde_json::to_vec_pretty(&campaign)
        .map_err(|error| error.to_string())
        .and_then(|bytes| std::fs::write(&args.out, bytes).map_err(|error| error.to_string()));
    if let Err(error) = written {
        eprintln!(
            "lingrep-perf: writing {} failed: {error}",
            args.out.display()
        );
        return std::process::ExitCode::FAILURE;
    }
    if campaign
        .manifest
        .catalogs
        .iter()
        .any(|catalog| catalog.path == args.primary_catalog && catalog.role == Role::Floor)
    {
        eprintln!(
            "lingrep-perf: warning: {} is a floor catalog; the verdict will evaluate a floor \
             catalog that is excluded from the substantive aggregate.",
            args.primary_catalog
        );
    }

    if campaign.manifest.output_capture == lingrep_perf::campaign::OutputCapture::Stream
        && campaign.manifest.primary_metric == lingrep_perf::campaign::Metric::Wall
    {
        eprintln!(
            "lingrep-perf: warning: --stream-output with a `wall` primary. The hasher paces both \
             arms on any catalog that publishes faster than it consumes, so wall there will \
             read ~1.0 whatever the change did — including, possibly, on the primary. Prefer \
             `--primary-metric user`, or drop --stream-output if the disk allows. The \
             adjudication reports every externally paced catalog."
        );
    }

    println!("{}", campaign.manifest_digest);
    std::process::ExitCode::SUCCESS
}

#[cfg(feature = "screen")]
fn run_digest_stream() -> std::process::ExitCode {
    let stdin = std::io::stdin();
    let mut reader = std::io::BufReader::new(stdin.lock());
    match lingrep_perf::orchestrate::stream_digest(&mut reader) {
        Ok(digest) => {
            println!("{digest}");
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("lingrep-perf: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "screen"))]
fn run_digest_stream() -> std::process::ExitCode {
    reject_without_screen("digest-stream")
}

#[cfg(feature = "screen")]
fn run_record(args: &RecordArgs) -> std::process::ExitCode {
    use lingrep_perf::orchestrate::{Execution, Measurement, OutputIdentity, record};

    let execution = Execution {
        argv: &args.argv,
        env: &args.env,
        affinity: &args.affinity,
        workers: args.workers,
        binary: &args.binary,
        inputs: &args.inputs,
    };
    let measurement = Measurement {
        catalog: args.catalog.clone(),
        arm: args.arm,
        block: args.block,
        order: args.order,
        mode: args.mode.clone(),
        ok: !args.failed,
        wall_s: args.wall,
        user_s: args.user,
        sys_s: args.sys,
        peak_rss_kb: args.peak_rss_kb,
    };
    let output = match (&args.output, &args.output_digest) {
        (Some(path), _) => OutputIdentity::File(path),
        (None, Some(digest)) => OutputIdentity::Digest(digest),
        (None, None) => {
            eprintln!("lingrep-perf: --output FILE or --output-digest DIGEST is required");
            return std::process::ExitCode::FAILURE;
        }
    };
    match record(&args.campaign, measurement, &execution, &output) {
        Ok(observation) => {
            println!(
                "{} {} block {} order {}: wall {:.3}s",
                observation.catalog,
                observation.arm,
                observation.block,
                observation.order,
                observation.wall_s
            );
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("lingrep-perf: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "screen"))]
fn run_digest(_file: &std::path::Path) -> std::process::ExitCode {
    reject_without_screen("digest")
}

#[cfg(not(feature = "screen"))]
fn run_declare(_args: &DeclareArgs) -> std::process::ExitCode {
    reject_without_screen("declare")
}

#[cfg(not(feature = "screen"))]
fn run_record(_args: &RecordArgs) -> std::process::ExitCode {
    reject_without_screen("record")
}

#[cfg(not(feature = "screen"))]
fn reject_without_screen(command: &str) -> std::process::ExitCode {
    eprintln!(
        "lingrep-perf: `{command}` requires the `screen` feature.\n\
         Run it through `scripts/perf_campaign.sh`, or build with `--features screen`."
    );
    std::process::ExitCode::FAILURE
}

#[cfg(feature = "screen")]
fn run_work(
    catalog: Option<String>,
    all: bool,
    json: bool,
    baseline: Option<&std::path::Path>,
) -> std::process::ExitCode {
    use lingrep_perf::work::{CatalogComparison, ScopeSelection, compare, measure};
    use std::io::Write;

    let scope = match (catalog, all) {
        (Some(catalog), _) => ScopeSelection::One(catalog),
        (None, true) => ScopeSelection::AllDiscovered,
        (None, false) => ScopeSelection::CampaignSuite,
    };
    let report = match measure(&scope) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("lingrep-perf: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };

    if json {
        let mut stdout = std::io::stdout().lock();
        let written = serde_json::to_writer_pretty(&mut stdout, &report)
            .map_err(|error| error.to_string())
            .and_then(|()| stdout.write_all(b"\n").map_err(|error| error.to_string()));
        return match written {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("lingrep-perf: writing the report failed: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }

    let Some(baseline) = baseline else {
        for (name, measurement) in &report.catalogs {
            let sentences = measurement.sentences;
            let work = &measurement.work;
            let counters = work
                .counters()
                .iter()
                .map(|(counter, value)| format!("{counter}={value}"))
                .collect::<Vec<_>>()
                .join(" ");
            let silent = if work.is_silent() { "  [no work]" } else { "" };
            println!("{name}\tsentences={sentences}\t{counters}{silent}");
        }
        return std::process::ExitCode::SUCCESS;
    };

    let text = match std::fs::read_to_string(baseline) {
        Ok(text) => text,
        Err(error) => {
            eprintln!(
                "lingrep-perf: {} is unreadable: {error}",
                baseline.display()
            );
            return std::process::ExitCode::FAILURE;
        }
    };
    let before = match serde_json::from_str(&text) {
        Ok(before) => before,
        Err(error) => {
            eprintln!(
                "lingrep-perf: {} is not a work report: {error}",
                baseline.display()
            );
            return std::process::ExitCode::FAILURE;
        }
    };

    let comparisons = match compare(&before, &report) {
        Ok(comparisons) => comparisons,
        Err(error) => {
            eprintln!("lingrep-perf: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };

    let mut moved = false;
    let mut incomparable = false;
    for (name, comparison) in comparisons {
        match comparison {
            CatalogComparison::InputChanged {
                before_sentences,
                after_sentences,
            } => {
                incomparable = true;
                println!(
                    "{name}\tINPUT CHANGED (sentences {before_sentences} -> {after_sentences}); \
                     counters are not comparable across a changed catalog or fixture"
                );
            }
            CatalogComparison::Compared { deltas } => {
                if deltas.is_empty() {
                    println!("{name}\tunchanged");
                    continue;
                }
                moved = true;
                for delta in deltas {
                    println!(
                        "{name}\t{}\t{} -> {} ({:+})",
                        delta.counter,
                        delta.before,
                        delta.after,
                        delta.change()
                    );
                }
            }
            CatalogComparison::Added => {
                moved = true;
                println!("{name}\tADDED since the baseline");
            }
            CatalogComparison::Removed => {
                moved = true;
                println!("{name}\tREMOVED since the baseline");
            }
        }
    }

    if incomparable {
        eprintln!(
            "\nlingrep-perf: at least one catalog was measured over different input than the \
             baseline was, so this run does not answer whether matcher work changed."
        );
        return std::process::ExitCode::FAILURE;
    }
    if !moved {
        println!("\nNo counter changed. Evaluate cost-per-unit effects with a timing campaign.");
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(not(feature = "screen"))]
fn run_work(
    _catalog: Option<String>,
    _all: bool,
    _json: bool,
    _baseline: Option<&std::path::Path>,
) -> std::process::ExitCode {
    eprintln!(
        "lingrep-perf: this binary was built without the `screen` feature, so no matcher work \
         counters are compiled in.\n\
         Run `just perf-work`, or build with `--features screen`."
    );
    std::process::ExitCode::FAILURE
}
