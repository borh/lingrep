//! Unit tests for campaign validation and adjudication on synthetic campaigns.

use super::*;

pub(crate) fn seal(mut campaign: Campaign) -> Campaign {
    let digest = campaign
        .manifest
        .digest()
        .expect("a synthetic manifest encodes");
    for observation in &mut campaign.observations {
        observation.manifest_digest.clone_from(&digest);
    }
    campaign.manifest_digest = digest;
    campaign
}

fn catalogs() -> Vec<CampaignCatalog> {
    vec![
        CampaignCatalog {
            path: "patterns/primary.lx".to_owned(),
            role: Role::Substantive,
            regimes: ["Lookaround".to_owned()].into_iter().collect(),
        },
        CampaignCatalog {
            path: "patterns/affected.lx".to_owned(),
            role: Role::Substantive,
            regimes: ["Lookaround".to_owned()].into_iter().collect(),
        },
        CampaignCatalog {
            path: "patterns/unaffected.lx".to_owned(),
            role: Role::Substantive,
            regimes: ["SameAs".to_owned()].into_iter().collect(),
        },
        CampaignCatalog {
            path: "patterns/floor.lx".to_owned(),
            role: Role::Floor,
            regimes: ["DecodeFloor".to_owned()].into_iter().collect(),
        },
    ]
}

fn manifest() -> Manifest {
    Manifest {
        campaign: "synthetic".to_owned(),
        tier: Tier::Two,
        bound: Bound::MemoryLatency,
        runner_up_bound: Some(Bound::Work),
        profile_evidence: Some("perf -F 499, AssertionSession 47.7%".to_owned()),
        ladder_rung: LadderRung::Representation,
        target: None,
        primary_catalog: "patterns/primary.lx".to_owned(),
        primary_metric: Metric::Wall,
        affected_regimes: ["Lookaround".to_owned()].into_iter().collect(),
        catalogs: catalogs(),
        modes: Vec::new(),
        minimum_useful_effect_pct: 1.0,
        guardrail_ceilings_pct: [
            (Metric::Wall, 2.0),
            (Metric::User, 2.0),
            (Metric::PeakRss, 5.0),
        ]
        .into_iter()
        .collect(),
        escalation_ladder: vec![3, 8, 20],
        calibration_wall_tolerance_pct: None,
        warmup_runs_per_arm: None,
        measurement_rig: None,
        declared_at_unix_seconds: None,
        calibration: None,
        build: BuildProfile {
            profile: "release".to_owned(),
            lto: "fat".to_owned(),
            codegen_units: 1,
        },
        machine: Machine {
            cpu_model: "AMD Ryzen 9 7950X3D".to_owned(),
            kernel: "7.1.7".to_owned(),
            rustc: "rustc 1.95.0".to_owned(),
        },
        workload: vec![WorkloadInput {
            path: "corpus.lingcorpus".to_owned(),
            kind: WorkloadKind::PreparedArtifact,
            identity: "blake3:corpus".to_owned(),
        }],
        catalog_corpora: BTreeMap::new(),
        workers: Some(8),
        output_capture: OutputCapture::File,
        command_template: vec![
            TemplateArg::Literal("matches".to_owned()),
            TemplateArg::Literal("--patterns".to_owned()),
            TemplateArg::Catalog,
            TemplateArg::Literal("--corpus".to_owned()),
            TemplateArg::Literal("corpus.lingcorpus".to_owned()),
            TemplateArg::Literal("--limit".to_owned()),
            TemplateArg::Literal("all".to_owned()),
        ],
        arms: Arms {
            a: Arm {
                label: "baseline".to_owned(),
                commit: "9bb64e23".to_owned(),
                binary_digest: "blake3:aaaa".to_owned(),
            },
            b: Arm {
                label: "candidate".to_owned(),
                commit: "worktree".to_owned(),
                binary_digest: "blake3:bbbb".to_owned(),
            },
        },
    }
}

pub(crate) fn run_at(
    catalog: &str,
    arm: ArmId,
    block: usize,
    order: usize,
    wall: f64,
) -> Observation {
    let mut observation = run(catalog, arm, block, order, wall);
    observation.manifest_digest = manifest().digest().expect("encodes");
    observation
}

fn run(catalog: &str, arm: ArmId, block: usize, order: usize, wall: f64) -> Observation {
    Observation {
        manifest_digest: String::new(),
        exec_fingerprint: format!("{catalog}:{arm}"),
        input_fingerprint: format!("{catalog}:input"),
        output_digest: format!("{catalog}-output"),
        catalog: catalog.to_owned(),
        arm,
        block,
        order,
        mode: None,
        ok: true,
        wall_s: wall,
        user_s: wall * 3.0,
        sys_s: 0.1,
        peak_rss_kb: 100_000.0,
    }
}

fn blocks(catalog: &str, count: usize, ratio: f64) -> Vec<Observation> {
    let mut observations = Vec::new();
    for index in 0..count {
        let base = 10.0 + f64::from(u32::try_from(index).expect("small")) * 0.1;
        observations.push(run(catalog, ArmId::A, index, 0, base));
        observations.push(run(catalog, ArmId::B, index, 1, base * ratio));
        observations.push(run(catalog, ArmId::B, index, 2, base * ratio));
        observations.push(run(catalog, ArmId::A, index, 3, base));
    }
    observations
}

fn noisy_blocks(catalog: &str, count: usize, ratios: &[f64]) -> Vec<Observation> {
    let mut observations = Vec::new();
    for index in 0..count {
        let base = 10.0;
        let ratio = ratios[index % ratios.len()];
        observations.push(run(catalog, ArmId::A, index, 0, base));
        observations.push(run(catalog, ArmId::B, index, 1, base * ratio));
        observations.push(run(catalog, ArmId::B, index, 2, base * ratio));
        observations.push(run(catalog, ArmId::A, index, 3, base));
    }
    observations
}

fn blocks_with_ratios(catalog: &str, ratios: &[f64]) -> Vec<Observation> {
    let mut observations = Vec::new();
    for (index, ratio) in ratios.iter().enumerate() {
        let base = 10.0;
        observations.push(run(catalog, ArmId::A, index, 0, base));
        observations.push(run(catalog, ArmId::B, index, 1, base * ratio));
        observations.push(run(catalog, ArmId::B, index, 2, base * ratio));
        observations.push(run(catalog, ArmId::A, index, 3, base));
    }
    observations
}

fn screen(catalog: &str, ratio: f64) -> Vec<Observation> {
    vec![
        run(catalog, ArmId::A, 0, 0, 10.0),
        run(catalog, ArmId::B, 0, 1, 10.0 * ratio),
    ]
}

pub(crate) fn campaign_with(primary_ratio: f64) -> Campaign {
    let mut observations = blocks("patterns/primary.lx", 3, primary_ratio);
    observations.extend(blocks("patterns/affected.lx", 3, 1.0));
    observations.extend(screen("patterns/unaffected.lx", 1.0));
    observations.extend(screen("patterns/floor.lx", 1.0));
    seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    })
}

fn adjudicated(campaign: &Campaign) -> Adjudication {
    adjudicate(campaign).expect("a valid campaign adjudicates")
}

#[test]
fn tier_two_assigns_blocks_to_primary_and_affected_and_screen_pair_to_rest() {
    let manifest = manifest();
    let catalogs = catalogs();

    assert_eq!(
        required_coverage(&manifest, &catalogs[0]),
        Coverage::Blocks(3)
    );
    assert_eq!(
        required_coverage(&manifest, &catalogs[1]),
        Coverage::Blocks(3)
    );
    assert_eq!(
        required_coverage(&manifest, &catalogs[2]),
        Coverage::ScreenPair
    );
    assert_eq!(
        required_coverage(&manifest, &catalogs[3]),
        Coverage::ScreenPair
    );
}

#[test]
fn tier_three_assigns_blocks_to_every_substantive_catalog() {
    let mut manifest = manifest();
    manifest.tier = Tier::Three;
    manifest.escalation_ladder = vec![5, 12, 30];
    let catalogs = catalogs();

    assert_eq!(
        required_coverage(&manifest, &catalogs[0]),
        Coverage::Blocks(5)
    );
    assert_eq!(
        required_coverage(&manifest, &catalogs[1]),
        Coverage::Blocks(5)
    );
    assert_eq!(
        required_coverage(&manifest, &catalogs[2]),
        Coverage::Blocks(3)
    );
    assert_eq!(
        required_coverage(&manifest, &catalogs[3]),
        Coverage::ScreenPair
    );
}

#[test]
fn tier_one_is_screen_pairs_throughout_so_it_never_reports_an_interval() {
    let mut manifest = manifest();
    manifest.tier = Tier::One;
    for catalog in &catalogs() {
        assert_eq!(required_coverage(&manifest, catalog), Coverage::ScreenPair);
    }
}

#[test]
fn a_tier_two_campaign_with_one_screen_pair_on_an_unaffected_catalog_is_accepted() {
    let adjudication = adjudicated(&campaign_with(0.95));
    assert_eq!(adjudication.verdict, Verdict::Win);
}

#[test]
fn failed_run_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.observations[0].ok = false;
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::FailedRun { .. })
    ));
}

#[test]
fn zero_second_run_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.observations[0].wall_s = 0.0;
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::FailedRun { .. })
    ));
}

#[test]
fn altered_manifest_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.manifest.minimum_useful_effect_pct = 0.1;
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::ManifestAltered { .. })
    ));
}

#[test]
fn observation_with_mismatched_manifest_digest_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.observations[0].manifest_digest = "blake3:somewhere-else".to_owned();
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::ManifestDigestMismatch { .. })
    ));
}

#[test]
fn the_manifest_digest_covers_every_field_that_changes_a_verdict() {
    let base = manifest().digest().expect("encodes");
    for edit in [
        |m: &mut Manifest| m.minimum_useful_effect_pct = 0.1,
        |m: &mut Manifest| m.tier = Tier::Three,
        |m: &mut Manifest| m.primary_metric = Metric::PeakRss,
        |m: &mut Manifest| m.escalation_ladder = vec![3, 8, 21],
        |m: &mut Manifest| m.catalogs.truncate(3),
        |m: &mut Manifest| m.build.profile = "dev".to_owned(),
        |m: &mut Manifest| m.machine.kernel = "7.1.8".to_owned(),
        |m: &mut Manifest| m.arms.b.binary_digest = "blake3:cccc".to_owned(),
    ] {
        let mut edited = manifest();
        edit(&mut edited);
        assert_ne!(
            base,
            edited.digest().expect("encodes"),
            "an edit that changes verdict inputs must change the manifest digest"
        );
    }
}

#[test]
fn non_finite_threshold_is_rejected() {
    for edit in [
        |m: &mut Manifest| m.minimum_useful_effect_pct = f64::NAN,
        |m: &mut Manifest| {
            m.guardrail_ceilings_pct.insert(Metric::Wall, f64::INFINITY);
        },
    ] {
        let mut campaign = campaign_with(0.95);
        edit(&mut campaign.manifest);
        assert!(matches!(
            adjudicate(&seal(campaign)),
            Err(Refusal::NonFiniteThreshold { .. })
        ));
    }
}

#[test]
fn mismatched_input_fingerprint_across_arms_is_rejected() {
    let mut campaign = campaign_with(0.95);
    let swapped = campaign
        .observations
        .iter_mut()
        .find(|observation| observation.catalog == "patterns/unaffected.lx")
        .expect("the screened catalog is measured");
    swapped.input_fingerprint = "blake3:a-different-corpus".to_owned();
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::InputFingerprintDiffers { .. })
    ));
}

#[test]
fn empty_workload_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.manifest.workload.clear();
    assert_eq!(
        adjudicate(&seal(campaign)),
        Err(Refusal::WorkloadNotDeclared)
    );
}

#[test]
fn mismatched_exec_fingerprint_within_arm_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.observations[1].exec_fingerprint = "different-binary".to_owned();
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::ExecFingerprintDiffers { .. })
    ));
}

#[test]
fn mismatched_output_digests_are_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.observations[1].output_digest = "different-output".to_owned();
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::OutputParityBroken { .. })
    ));
}

#[test]
fn unbalanced_block_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.observations[1].arm = ArmId::A;
    campaign.observations[1].exec_fingerprint = "patterns/primary.lx:a".to_owned();
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::UnbalancedArms { .. })
    ));
}

#[test]
fn short_coverage_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.observations.retain(|observation| {
        !(observation.catalog == "patterns/primary.lx" && observation.block == 2)
    });
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::CoverageShort { .. })
    ));
}

#[test]
fn unmeasured_suite_catalog_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign
        .observations
        .retain(|observation| observation.catalog != "patterns/floor.lx");
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::CatalogNotMeasured { .. })
    ));
}

#[test]
fn invalid_ladder_is_rejected() {
    for ladder in [vec![], vec![2, 8], vec![8, 3]] {
        let mut campaign = campaign_with(0.95);
        campaign.manifest.escalation_ladder = ladder;
        let campaign = seal(campaign);
        assert!(matches!(
            adjudicate(&campaign),
            Err(Refusal::InvalidLadder { .. })
        ));
    }
}

#[test]
fn a_dev_build_invalidates_the_whole_campaign() {
    let mut campaign = campaign_with(0.95);
    campaign.manifest.build.profile = "dev".to_owned();
    let campaign = seal(campaign);
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::NotAReleaseBuild { .. })
    ));
}

#[test]
fn missing_or_blank_profile_evidence_is_rejected() {
    for evidence in [None, Some(String::new()), Some("   ".to_owned())] {
        let mut campaign = campaign_with(0.95);
        campaign.manifest.profile_evidence = evidence;
        let campaign = seal(campaign);
        assert_eq!(
            adjudicate(&campaign),
            Err(Refusal::BoundWithoutProfileEvidence)
        );
    }
}

#[test]
fn tier_one_missing_declared_mode_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.manifest.tier = Tier::One;
    campaign.manifest.escalation_ladder = vec![1];
    campaign.manifest.modes = vec!["prepared-v7".to_owned(), "direct".to_owned()];
    for observation in &mut campaign.observations {
        observation.mode = Some("prepared-v7".to_owned());
    }
    let campaign = seal(campaign);
    assert_eq!(
        adjudicate(&campaign),
        Err(Refusal::ModeNotMeasured {
            mode: "direct".to_owned()
        })
    );
}

#[test]
fn primary_catalog_outside_suite_is_rejected() {
    let mut campaign = campaign_with(0.95);
    campaign.manifest.primary_catalog = "patterns/not-in-suite.lx".to_owned();
    let campaign = seal(campaign);
    assert!(matches!(
        adjudicate(&campaign),
        Err(Refusal::UnknownPrimaryCatalog { .. })
    ));
}

#[test]
fn a_clear_improvement_beyond_the_minimum_is_a_win() {
    assert_eq!(adjudicated(&campaign_with(0.90)).verdict, Verdict::Win);
}

#[test]
fn an_improvement_short_of_the_minimum_is_reverted_not_kept() {
    assert_eq!(
        adjudicated(&campaign_with(0.995)).verdict,
        Verdict::RevertBelowMinimum
    );
}

#[test]
fn a_primary_that_regressed_is_its_own_verdict_not_inconclusive() {
    let campaign = campaign_with(1.015);
    let mut manifest = campaign.manifest.clone();
    manifest.guardrail_ceilings_pct.insert(Metric::Wall, 10.0);
    let campaign = seal(Campaign {
        manifest,
        ..campaign
    });

    assert_eq!(
        adjudicated(&campaign).verdict,
        Verdict::RevertPrimaryRegressed
    );
}

#[test]
fn a_guardrail_past_its_ceiling_outranks_a_primary_win() {
    let mut observations = blocks("patterns/primary.lx", 3, 0.80);
    observations.extend(blocks("patterns/affected.lx", 3, 1.20));
    observations.extend(screen("patterns/unaffected.lx", 1.0));
    observations.extend(screen("patterns/floor.lx", 1.0));
    let campaign = seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    });

    assert!(matches!(
        adjudicated(&campaign).verdict,
        Verdict::RejectGuardrail { .. }
    ));
}

#[test]
fn a_screen_pair_over_its_ceiling_escalates_and_never_rejects() {
    let mut observations = blocks("patterns/primary.lx", 3, 0.95);
    observations.extend(blocks("patterns/affected.lx", 3, 1.0));
    observations.extend(screen("patterns/unaffected.lx", 1.30));
    observations.extend(screen("patterns/floor.lx", 1.0));
    let campaign = seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    });

    let adjudication = adjudicated(&campaign);
    let stream = adjudication
        .streams
        .iter()
        .find(|stream| stream.catalog == "patterns/unaffected.lx" && stream.metric == Metric::Wall)
        .expect("the screened catalog has a wall stream");

    assert_eq!(stream.outcome, StreamOutcome::EscalateGuardrail);
    assert!(stream.effect.is_screen());
    assert!(
        !adjudication
            .streams
            .iter()
            .any(|stream| stream.outcome == StreamOutcome::RejectGuardrail),
        "a screen must never produce a rejection"
    );
}

#[test]
fn a_screen_pair_within_its_ceiling_is_marked_screened_not_passed() {
    let adjudication = adjudicated(&campaign_with(0.90));
    let stream = adjudication
        .streams
        .iter()
        .find(|stream| stream.catalog == "patterns/unaffected.lx" && stream.metric == Metric::Wall)
        .expect("the screened catalog has a wall stream");

    assert_eq!(stream.outcome, StreamOutcome::Screened);
    assert!(adjudication.aggregate_includes_screens);
}

#[test]
fn the_aggregate_covers_substantive_catalogs_and_excludes_the_floor() {
    let adjudication = adjudicated(&campaign_with(0.90));
    let aggregate = adjudication
        .aggregate
        .expect("substantive catalogs measured");

    let expected = (0.90_f64.ln() / 3.0).exp();
    assert!(
        (aggregate - expected).abs() < 1.0e-6,
        "aggregate {aggregate} should be the geometric mean {expected}"
    );
}

#[test]
fn aggregate_flags_when_screens_are_included() {
    assert!(adjudicated(&campaign_with(0.95)).aggregate_includes_screens);
}

#[test]
fn no_declared_target_emits_no_target_met() {
    assert_eq!(adjudicated(&campaign_with(0.90)).target_met, None);
}

#[test]
fn a_declared_target_is_computed_not_asserted() {
    let mut campaign = campaign_with(0.50);
    campaign.manifest.target = Some(Target {
        catalog: "patterns/primary.lx".to_owned(),
        metric: Metric::Wall,
        below: 6.0,
    });
    assert_eq!(adjudicated(&seal(campaign.clone())).target_met, Some(true));

    campaign.manifest.target = Some(Target {
        catalog: "patterns/primary.lx".to_owned(),
        metric: Metric::Wall,
        below: 4.0,
    });
    assert_eq!(adjudicated(&seal(campaign)).target_met, Some(false));
}

pub(crate) fn campaign_with_unresolved_guardrail() -> Campaign {
    let mut observations = blocks("patterns/primary.lx", 3, 0.80);
    observations.extend(noisy_blocks("patterns/affected.lx", 3, &[0.98, 1.02, 1.00]));
    observations.extend(screen("patterns/unaffected.lx", 1.0));
    observations.extend(screen("patterns/floor.lx", 1.0));
    seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    })
}

pub(crate) fn campaign_with_a_stuck_catalog_beside_a_blocking_one() -> Campaign {
    let mut observations = blocks("patterns/primary.lx", 3, 0.80);
    observations.extend(noisy_blocks(
        "patterns/affected.lx",
        20,
        &[1.015, 1.025, 1.020],
    ));
    observations.extend(screen("patterns/unaffected.lx", 1.30));
    observations.extend(screen("patterns/floor.lx", 1.0));
    seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    })
}

pub(crate) fn campaign_with_escalating_screen() -> Campaign {
    let mut observations = blocks("patterns/primary.lx", 3, 0.95);
    observations.extend(blocks("patterns/affected.lx", 3, 1.0));
    observations.extend(screen("patterns/unaffected.lx", 1.30));
    observations.extend(screen("patterns/floor.lx", 1.0));
    seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    })
}

#[test]
fn the_current_look_is_derived_from_blocks_not_from_the_ladder_length() {
    let adjudication = adjudicated(&campaign_with(0.90));
    assert_eq!(
        adjudication.look, 1,
        "three blocks is the first rung of [3, 8, 20]"
    );
    assert_eq!(adjudication.looks, 3, "the ladder length is Bonferroni's K");
}

#[test]
fn a_campaign_at_the_last_rung_is_exhausted_rather_than_merely_inconclusive() {
    let mut observations = noisy_blocks("patterns/primary.lx", 20, &[0.98, 1.02, 0.99, 1.01]);
    observations.extend(blocks("patterns/affected.lx", 3, 1.0));
    observations.extend(screen("patterns/unaffected.lx", 1.0));
    observations.extend(screen("patterns/floor.lx", 1.0));
    let campaign = seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    });

    let adjudication = adjudicated(&campaign);
    assert_eq!(adjudication.look, 3);
    assert_eq!(adjudication.verdict, Verdict::InconclusiveExhausted);
}

#[test]
fn a_campaign_at_an_early_rung_is_inconclusive_and_can_still_escalate() {
    let mut observations = noisy_blocks("patterns/primary.lx", 3, &[0.998, 1.002, 1.0]);
    observations.extend(blocks("patterns/affected.lx", 3, 1.0));
    observations.extend(screen("patterns/unaffected.lx", 1.0));
    observations.extend(screen("patterns/floor.lx", 1.0));
    let campaign = seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    });

    let adjudication = adjudicated(&campaign);
    assert_eq!(adjudication.look, 1);
    assert_eq!(adjudication.verdict, Verdict::Inconclusive);
}

#[test]
fn a_screen_over_its_ceiling_outranks_a_winning_primary() {
    let mut observations = blocks("patterns/primary.lx", 3, 0.80);
    observations.extend(blocks("patterns/affected.lx", 3, 1.0));
    observations.extend(screen("patterns/unaffected.lx", 1.30));
    observations.extend(screen("patterns/floor.lx", 1.0));
    let campaign = seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    });

    let adjudication = adjudicated(&campaign);
    assert_eq!(
        adjudication.verdict,
        Verdict::EscalateGuardrail {
            catalog: "patterns/unaffected.lx".to_owned(),
            metric: Metric::Wall,
        },
        "an unadjudicated guardrail outranks a primary that would otherwise win"
    );
}

#[test]
fn an_escalate_guardrail_is_never_reported_as_exhausted() {
    let mut observations = blocks("patterns/primary.lx", 20, 0.80);
    observations.extend(blocks("patterns/affected.lx", 3, 1.0));
    observations.extend(screen("patterns/unaffected.lx", 1.30));
    observations.extend(screen("patterns/floor.lx", 1.0));
    let campaign = seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    });

    let adjudication = adjudicated(&campaign);
    assert_eq!(adjudication.look, 3, "the primary is at the last rung");
    assert!(matches!(
        adjudication.verdict,
        Verdict::EscalateGuardrail { .. }
    ));
}

#[test]
fn a_win_unblocked_by_a_guardrail_clearing_is_not_an_ordinary_win() {
    let mut observations = blocks("patterns/primary.lx", 8, 0.80);
    observations.extend(blocks_with_ratios(
        "patterns/affected.lx",
        &[0.98, 1.02, 1.00, 1.0, 1.0, 1.0, 1.0, 1.0],
    ));
    observations.extend(screen("patterns/unaffected.lx", 1.0));
    observations.extend(screen("patterns/floor.lx", 1.0));
    let campaign = seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    });

    let adjudication = adjudicated(&campaign);
    assert_eq!(adjudication.look, 2, "eight blocks is the second rung");
    assert_eq!(
        adjudication.verdict,
        Verdict::WinPendingConfirmation {
            unblocked_by: "patterns/affected.lx on wall".to_owned()
        },
        "the guardrail was unresolved at look 1 and clear at look 2"
    );
}

#[test]
fn a_win_whose_guardrails_were_always_clear_is_an_ordinary_win() {
    let mut observations = blocks("patterns/primary.lx", 8, 0.80);
    observations.extend(blocks("patterns/affected.lx", 8, 1.0));
    observations.extend(screen("patterns/unaffected.lx", 1.0));
    observations.extend(screen("patterns/floor.lx", 1.0));
    let campaign = seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    });

    assert_eq!(adjudicated(&campaign).verdict, Verdict::Win);
}

#[test]
fn the_target_is_the_candidate_arms_mean_not_its_worst_run() {
    let mut campaign = campaign_with(0.80);
    campaign.manifest.target = Some(Target {
        catalog: "patterns/primary.lx".to_owned(),
        metric: Metric::Wall,
        below: 10.0,
    });
    for observation in &mut campaign.observations {
        if observation.catalog == "patterns/primary.lx" && observation.arm == ArmId::B {
            observation.wall_s = 8.0;
        }
    }
    if let Some(outlier) = campaign.observations.iter_mut().find(|observation| {
        observation.catalog == "patterns/primary.lx" && observation.arm == ArmId::B
    }) {
        outlier.wall_s = 12.0;
    }
    assert_eq!(adjudicated(&seal(campaign)).target_met, Some(true));
}

#[test]
fn a_guardrail_on_the_primary_catalog_also_gates_a_pending_win() {
    let mut observations = blocks("patterns/primary.lx", 8, 0.80);
    for observation in &mut observations {
        let spread = match observation.block {
            0 => 0.98,
            1 => 1.02,
            _ => 1.0,
        };
        if observation.arm == ArmId::B {
            observation.peak_rss_kb = 100_000.0 * spread;
        }
    }
    observations.extend(blocks("patterns/affected.lx", 3, 1.0));
    observations.extend(screen("patterns/unaffected.lx", 1.0));
    observations.extend(screen("patterns/floor.lx", 1.0));
    let campaign = seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    });

    assert_eq!(
        adjudicated(&campaign).verdict,
        Verdict::WinPendingConfirmation {
            unblocked_by: "patterns/primary.lx on peak_rss".to_owned()
        },
        "a guardrail on the primary catalog is still a guardrail"
    );
}

#[test]
fn a_sealed_command_reconstructs_exactly_for_the_catalog_under_measurement() {
    let manifest = manifest();
    assert_eq!(
        manifest.expected_argv("patterns/argument-structure/double-wo.lx"),
        Ok(Some(vec![
            "matches".to_owned(),
            "--patterns".to_owned(),
            "patterns/argument-structure/double-wo.lx".to_owned(),
            "--corpus".to_owned(),
            "corpus.lingcorpus".to_owned(),
            "--limit".to_owned(),
            "all".to_owned(),
        ])),
        "placeholder substitutes the catalog and preserves all literal arguments",
    );
}

#[test]
fn a_sealed_command_selects_the_prepared_corpus_assigned_to_each_catalog() {
    let mut manifest = manifest();
    manifest.command_template = vec![
        TemplateArg::Literal("matches".to_owned()),
        TemplateArg::Literal("--patterns".to_owned()),
        TemplateArg::Catalog,
        TemplateArg::Literal("--corpus".to_owned()),
        TemplateArg::Corpus,
    ];
    manifest.catalog_corpora = [
        (
            "patterns/primary.lx".to_owned(),
            "morphology.lingcorpus".to_owned(),
        ),
        (
            "patterns/affected.lx".to_owned(),
            "dependencies.lingcorpus".to_owned(),
        ),
    ]
    .into_iter()
    .collect();

    assert_eq!(
        manifest
            .expected_argv("patterns/primary.lx")
            .expect("the primary has a corpus"),
        Some(vec![
            "matches".to_owned(),
            "--patterns".to_owned(),
            "patterns/primary.lx".to_owned(),
            "--corpus".to_owned(),
            "morphology.lingcorpus".to_owned(),
        ])
    );
    assert_eq!(
        manifest
            .expected_argv("patterns/affected.lx")
            .expect("the affected catalog has a corpus")
            .expect("the command is sealed")
            .last()
            .map(String::as_str),
        Some("dependencies.lingcorpus")
    );
    assert!(matches!(
        manifest.expected_argv("patterns/unaffected.lx"),
        Err(TemplateResolutionError::CorpusNotMapped { .. })
    ));
}

#[test]
fn an_empty_catalog_corpus_map_preserves_the_archived_manifest_encoding() {
    let manifest = manifest();
    let encoded = serde_json::to_vec(&manifest).expect("manifest encoding");
    let json: serde_json::Value = serde_json::from_slice(&encoded).expect("the encoding is JSON");
    assert!(
        json.get("catalog_corpora").is_none(),
        "empty catalog_corpora must be omitted so archived manifest digests stay unchanged"
    );
    let decoded: Manifest = serde_json::from_slice(&encoded).expect("manifest round trip");
    assert_eq!(decoded.digest(), manifest.digest());
}

#[test]
fn changing_a_catalogs_prepared_corpus_changes_the_manifest_seal() {
    let mut first = manifest();
    first.catalog_corpora.insert(
        "patterns/primary.lx".to_owned(),
        "morphology.lingcorpus".to_owned(),
    );
    let mut second = first.clone();
    second.catalog_corpora.insert(
        "patterns/primary.lx".to_owned(),
        "dependencies.lingcorpus".to_owned(),
    );
    assert_ne!(first.digest(), second.digest());
}

#[test]
fn empty_command_template_returns_none_from_expected_argv() {
    let mut manifest = manifest();
    manifest.command_template = Vec::new();
    assert_eq!(
        manifest.expected_argv("patterns/argument-structure/double-wo.lx"),
        Ok(None),
        "None causes record to skip command comparison for manifests without a template",
    );
}

#[test]
fn misspelled_template_hole_is_rejected() {
    assert!(TemplateArg::parse("{catlog}").is_err());
    assert!(TemplateArg::parse("{}").is_ok(), "not hole-shaped");
    assert_eq!(TemplateArg::parse("{catalog}"), Ok(TemplateArg::Catalog));
    assert_eq!(TemplateArg::parse("{corpus}"), Ok(TemplateArg::Corpus));
    assert_eq!(
        TemplateArg::parse("--limit"),
        Ok(TemplateArg::Literal("--limit".to_owned())),
    );
}

#[test]
fn template_argument_with_newline_or_nul_is_rejected() {
    assert!(TemplateArg::parse("--patterns\nx").is_err());
    assert!(TemplateArg::parse("a\0b").is_err());
}

#[test]
fn occupancy_is_reported_per_catalog_against_the_sealed_pool() {
    let campaign = campaign_with(1.0);
    let occupancy = worker_normalized_cpu_occupancy(&campaign);
    let primary = occupancy
        .get("patterns/primary.lx")
        .copied()
        .expect("the primary was measured");
    assert!(
        (primary - 0.375).abs() < 1.0e-9,
        "fixture runs at user = 3 * wall with 8 workers: {primary}",
    );
    assert_eq!(occupancy.len(), 4);
}

#[test]
fn wall_planning_estimate_reports_implied_user_reduction() {
    let mut campaign = campaign_with(1.0);
    campaign.manifest.minimum_useful_effect_pct = 5.0;
    let estimate = wall_planning_estimate(&campaign).expect("wall primary produces an estimate");
    assert!(estimate.contains("13%"), "5% / 0.375: {estimate}");
    assert!(estimate.contains("occupancy 0.37"), "{estimate}");
    assert!(
        !estimate.contains("more user time than there is"),
        "13% implied user reduction is below 100%: {estimate}",
    );
}

#[test]
fn a_minimum_implying_more_user_time_than_exists_is_stated_as_unreachable() {
    let mut campaign = campaign_with(1.0);
    campaign.manifest.minimum_useful_effect_pct = 40.0;
    let estimate = wall_planning_estimate(&campaign).expect("wall primary produces an estimate");
    assert!(
        estimate.contains("more user time than there is"),
        "40% / 0.375 is 107%: {estimate}",
    );
    assert!(
        estimate.contains("I/O or decode"),
        "must distinguish I/O or decode bounds: {estimate}",
    );
}

#[test]
fn non_wall_or_unsealed_worker_campaign_returns_no_wall_planning_estimate() {
    let mut campaign = campaign_with(1.0);
    campaign.manifest.primary_metric = Metric::User;
    assert!(
        wall_planning_estimate(&campaign).is_none(),
        "planning estimate applies only when primary metric is wall",
    );

    campaign.manifest.primary_metric = Metric::Wall;
    campaign.manifest.workers = None;
    assert!(
        wall_planning_estimate(&campaign).is_none(),
        "planning estimate requires a sealed worker count",
    );
}

#[test]
fn the_budget_prices_the_metric_family_and_not_the_ladder_alone() {
    let campaign = campaign_with(0.9);
    assert_eq!(campaign.manifest.escalation_ladder.len(), 3);
    assert_eq!(
        campaign.decisions(),
        9,
        "three looks * three verdict-bearing metrics",
    );
    assert_eq!(adjudicated(&campaign).decisions, 9);
}

#[test]
fn recording_a_selection_does_not_change_the_budget() {
    let mut campaign = campaign_with(0.9);
    let before = campaign.decisions();
    reselect(&mut campaign, Metric::User, "the workload is not CPU-bound").expect("a selection");
    reselect(&mut campaign, Metric::Wall, "and back again").expect("a second selection");
    assert_eq!(campaign.decisions(), before);
}

#[test]
fn reselect_updates_effective_primary_metric_without_changing_manifest() {
    let mut campaign = campaign_with(0.9);
    assert_eq!(campaign.effective_primary_metric(), Metric::Wall);

    reselect(&mut campaign, Metric::User, "the workload is not CPU-bound").expect("a selection");
    assert_eq!(campaign.effective_primary_metric(), Metric::User);
    assert_eq!(
        campaign.manifest.primary_metric,
        Metric::Wall,
        "manifest preserves the originally declared primary metric",
    );
    assert_eq!(adjudicated(&campaign).primary_metric, Metric::User);
}

#[test]
fn after_reselection_a_late_clear_on_the_original_metric_requires_confirmation() {
    let mut campaign = campaign_with(1.0);
    let primary = &campaign.manifest.primary_catalog;
    campaign.observations.retain(|o| o.catalog != *primary);
    let mut observations = blocks_with_ratios(primary, &[0.98, 1.02, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]);
    for observation in &mut observations {
        if observation.arm == ArmId::B {
            observation.user_s = 24.0;
        }
    }
    campaign.observations.extend(observations);
    let mut campaign = seal(campaign);
    reselect(&mut campaign, Metric::User, "Compare CPU time").expect("reselect");
    assert_eq!(
        adjudicated(&campaign).verdict,
        Verdict::WinPendingConfirmation {
            unblocked_by: "patterns/primary.lx on wall".to_owned()
        }
    );
}

#[test]
fn reselect_rejects_repeated_metric_and_blank_reason() {
    let mut campaign = campaign_with(0.9);
    assert_eq!(
        reselect(&mut campaign, Metric::Wall, "no reason to"),
        Err(Refusal::SelectionRepeatsMetric {
            metric: Metric::Wall
        }),
    );
    assert_eq!(
        reselect(&mut campaign, Metric::User, "   "),
        Err(Refusal::SelectionReasonEmpty),
    );
    assert!(campaign.selections.is_empty());
}

fn paced_blocks(catalog: &str, count: usize, wall_ratio: f64, user_ratio: f64) -> Vec<Observation> {
    let mut observations = Vec::new();
    for index in 0..count {
        let base = 10.0 + f64::from(u32::try_from(index).expect("small")) * 0.1;
        for (arm, order) in [(ArmId::A, 0), (ArmId::B, 1), (ArmId::B, 2), (ArmId::A, 3)] {
            let candidate = arm == ArmId::B;
            let wall = base * if candidate { wall_ratio } else { 1.0 };
            let mut observation = run(catalog, arm, index, order, wall);
            observation.user_s = base * 3.0 * if candidate { user_ratio } else { 1.0 };
            observations.push(observation);
        }
    }
    observations
}

fn paced_campaign(wall_ratio: f64, user_ratio: f64) -> Campaign {
    let mut observations = blocks("patterns/primary.lx", 3, 0.5);
    observations.extend(paced_blocks(
        "patterns/affected.lx",
        3,
        wall_ratio,
        user_ratio,
    ));
    observations.extend(screen("patterns/unaffected.lx", 1.0));
    observations.extend(screen("patterns/floor.lx", 1.0));
    seal(Campaign {
        manifest: manifest(),
        manifest_digest: String::new(),
        observations,
        selections: Vec::new(),
    })
}

#[test]
fn flat_wall_with_improved_user_is_reported_as_externally_paced() {
    let campaign = paced_campaign(1.0, 0.7);
    let adjudication = adjudicated(&campaign);

    let paced: Vec<&str> = adjudication
        .externally_paced
        .iter()
        .map(|entry| entry.catalog.as_str())
        .collect();
    assert_eq!(paced, ["patterns/affected.lx"]);
}

#[test]
fn matching_wall_and_user_improvement_is_not_externally_paced() {
    let campaign = paced_campaign(0.7, 0.7);
    assert!(adjudicated(&campaign).externally_paced.is_empty());
}

#[test]
fn a_user_regression_beside_a_flat_wall_is_not_paced() {
    let campaign = paced_campaign(1.0, 1.4);
    assert!(adjudicated(&campaign).externally_paced.is_empty());
}

#[test]
fn a_screen_pair_is_never_paced() {
    let campaign = paced_campaign(1.0, 0.7);
    let adjudication = adjudicated(&campaign);
    assert!(
        !adjudication
            .externally_paced
            .iter()
            .any(|entry| entry.catalog == "patterns/unaffected.lx"
                || entry.catalog == "patterns/floor.lx")
    );
}

pub(crate) fn calibration() -> Campaign {
    let mut campaign = campaign_with(1.0);
    campaign.manifest.calibration_wall_tolerance_pct = Some(2.0);
    campaign.manifest.escalation_ladder = vec![3];
    campaign
        .manifest
        .catalogs
        .retain(|catalog| catalog.path == campaign.manifest.primary_catalog);
    campaign.manifest.arms.b.binary_digest = campaign.manifest.arms.a.binary_digest.clone();
    campaign
        .observations
        .retain(|observation| observation.catalog == campaign.manifest.primary_catalog);
    seal(campaign)
}

#[test]
fn calibration_plans_for_the_fixed_sample_even_after_the_tier_minimum() {
    for complete in [0, 5, 32] {
        let mut campaign = calibration();
        campaign.manifest.tier = Tier::Three;
        campaign.manifest.escalation_ladder = vec![32];
        campaign.observations = blocks(&campaign.manifest.primary_catalog, complete, 1.0);
        let rows = crate::plan::plan(&seal(campaign)).expect("valid calibration");
        assert_eq!(rows[0].required, 32);
        assert_eq!(rows[0].complete, complete);
        assert_eq!(rows[0].outstanding(), complete < 32);
    }
}

#[test]
fn fixed_calibration_uses_identical_binaries_and_checks_output_parity() {
    let campaign = calibration();
    let effect = calibration_effect(&campaign).unwrap();
    assert_eq!(effect.blocks, 3);
    assert_eq!(effect.ratio, 1.0);
    assert!(adjudicate(&campaign).is_err());
    let mut changed = campaign.clone();
    changed.manifest.arms.b.binary_digest = "different".to_owned();
    assert!(calibration_effect(&seal(changed)).is_err());
    let mut changed = campaign;
    changed.observations[0].output_digest = "different".to_owned();
    assert!(calibration_effect(&changed).is_err());
}

#[test]
fn calibration_rejects_changed_seals_and_extended_or_incomplete_samples() {
    let campaign = calibration();
    let mut changed = campaign.clone();
    changed.manifest.calibration_wall_tolerance_pct = Some(3.0);
    assert!(calibration_effect(&changed).is_err());
    let mut changed = campaign.clone();
    changed.observations.pop();
    assert!(calibration_effect(&changed).is_err());
    let mut changed = campaign;
    changed.observations.extend(
        blocks("patterns/primary.lx", 4, 1.0)
            .into_iter()
            .filter(|observation| observation.block == 3),
    );
    assert!(calibration_effect(&changed).is_err());
}

#[test]
fn every_command_line_spelling_is_the_campaign_file_spelling() {
    fn spellings<T: clap::ValueEnum + Serialize>() -> Vec<(String, serde_json::Value)> {
        T::value_variants()
            .iter()
            .map(|variant| {
                let typed = variant
                    .to_possible_value()
                    .expect("no variant is skipped")
                    .get_name()
                    .to_owned();
                (typed, serde_json::to_value(variant).expect("encodes"))
            })
            .collect()
    }
    for (typed, stored) in [
        spellings::<ArmId>(),
        spellings::<Metric>(),
        spellings::<Bound>(),
        spellings::<LadderRung>(),
    ]
    .concat()
    {
        assert_eq!(serde_json::Value::String(typed), stored);
    }
}
