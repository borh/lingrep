//! Unit tests for campaign planning over synthetic campaigns.

use super::*;
use crate::campaign::ArmId;
use crate::campaign::tests::{
    calibration, campaign_with, campaign_with_a_stuck_catalog_beside_a_blocking_one,
    campaign_with_escalating_screen, campaign_with_unresolved_guardrail,
};

fn row<'a>(rows: &'a [Row], catalog: &str) -> &'a Row {
    rows.iter()
        .find(|row| row.catalog == catalog)
        .expect("every catalog in the suite is planned")
}

#[test]
fn plan_rejects_broken_output_parity_on_complete_campaign() {
    for mut campaign in [campaign_with(0.80), calibration()] {
        assert!(
            plan(&campaign)
                .expect("valid campaign")
                .iter()
                .all(|row| !row.outstanding())
        );
        campaign.observations[0].output_digest.push('x');
        assert!(matches!(
            plan(&campaign),
            Err(Refusal::OutputParityBroken { .. })
        ));
    }
}

#[test]
fn resolved_campaign_at_tier_minimum_has_no_outstanding_work() {
    let campaign = campaign_with(0.80);
    let rows = plan(&campaign).expect("valid campaign");
    assert!(
        rows.iter().all(|row| !row.outstanding()),
        "resolved campaign at minimum coverage has no outstanding rows: {rows:?}"
    );
}

#[test]
fn interrupted_block_is_reported_as_partial() {
    let mut campaign = campaign_with(0.80);
    campaign.observations.retain(|observation| {
        observation.catalog != "patterns/primary.lx"
            || observation.block < 2
            || observation.order == 0
    });

    let primary = row(
        &plan(&campaign).expect("valid campaign"),
        "patterns/primary.lx",
    )
    .clone();
    assert_eq!(primary.complete, 2, "two complete blocks");
    assert_eq!(primary.partial_runs, 1, "block 2 has one recorded run");
    assert!(primary.outstanding());
}

#[test]
fn unresolved_guardrail_requires_next_ladder_rung_for_that_catalog() {
    let campaign = campaign_with_unresolved_guardrail();
    let rows = plan(&campaign).expect("valid campaign");
    let affected = row(&rows, "patterns/affected.lx");

    assert_eq!(affected.required, 8, "next rung above 3 in [3, 8, 20]");
    assert!(affected.outstanding());
    assert!(
        !row(&rows, "patterns/unaffected.lx").outstanding(),
        "escalation is per catalog, not per campaign"
    );
}

#[test]
fn escalating_screen_requires_blocks_at_first_ladder_rung() {
    let campaign = campaign_with_escalating_screen();
    let rows = plan(&campaign).expect("valid campaign");
    let escalating = row(&rows, "patterns/unaffected.lx");

    assert_eq!(escalating.kind, "blocks");
    assert_eq!(escalating.required, 3);
    assert!(escalating.outstanding());
}

#[test]
fn next_rung_returns_none_at_last_ladder_rung() {
    let ladder = [3, 8, 20];
    assert_eq!(next_rung(&ladder, 3), Some(8));
    assert_eq!(next_rung(&ladder, 8), Some(20));
    assert_eq!(next_rung(&ladder, 20), None);
}

#[test]
fn promoted_screen_requires_three_full_blocks_after_block_zero() {
    let campaign = campaign_with_escalating_screen();
    let escalating = row(
        &plan(&campaign).expect("valid campaign"),
        "patterns/unaffected.lx",
    )
    .clone();

    assert_eq!(escalating.kind, "blocks");
    assert_eq!(escalating.required, 3, "three full blocks");
    assert_eq!(
        escalating.complete, 0,
        "screen pair does not count as a block"
    );
    assert_eq!(
        (
            escalating.next_block,
            escalating.next_order,
            escalating.next_width
        ),
        (1, 0, 4),
        "next unit is a four-run block after the two-run screen"
    );
}

#[test]
fn a_promoted_catalog_can_be_driven_to_completion() {
    let mut campaign = campaign_with_escalating_screen();
    let catalog = "patterns/unaffected.lx";

    for _ in 0..64 {
        let row = row(&plan(&campaign).expect("valid campaign"), catalog).clone();
        if !row.outstanding() {
            break;
        }
        let arms: &[ArmId] = if row.next_width == 2 {
            &[ArmId::A, ArmId::B]
        } else if row.next_block.is_multiple_of(2) {
            &[ArmId::A, ArmId::B, ArmId::B, ArmId::A]
        } else {
            &[ArmId::B, ArmId::A, ArmId::A, ArmId::B]
        };
        for (order, arm) in arms.iter().enumerate().skip(row.next_order) {
            let expected = crate::campaign::progress(&campaign, catalog).next;
            assert_eq!(
                expected,
                (row.next_block, order),
                "progress and plan must return the same next (block, order)"
            );
            campaign.observations.push(crate::campaign::tests::run_at(
                catalog,
                *arm,
                row.next_block,
                order,
                10.0,
            ));
        }
    }

    let final_row = row(&plan(&campaign).expect("valid campaign"), catalog).clone();
    assert!(
        !final_row.outstanding(),
        "promotion completes: {final_row:?}"
    );
    assert_eq!(final_row.complete, 3);
    assert_eq!(
        crate::campaign::progress(&campaign, catalog).blocks,
        3,
        "three four-run blocks after the screen at block 0"
    );
}

#[test]
fn exhausted_catalog_does_not_suppress_other_blocking_catalogs() {
    let campaign = campaign_with_a_stuck_catalog_beside_a_blocking_one();
    let rows = plan(&campaign).expect("valid campaign");

    let stuck = row(&rows, "patterns/affected.lx");
    assert_eq!(stuck.complete, 20);
    assert!(!stuck.outstanding());
    assert_eq!(stuck.reason, "ladder exhausted; no further blocks required");

    let blocked = row(&rows, "patterns/unaffected.lx");
    assert_eq!(blocked.kind, "blocks");
    assert_eq!(blocked.required, 3);
    assert!(
        blocked.outstanding(),
        "blocking catalog requires its next rung even when another catalog is exhausted: {blocked:?}"
    );
}

#[test]
fn escalation_applies_to_every_blocking_catalog() {
    let campaign = campaign_with_a_stuck_catalog_beside_a_blocking_one();
    let rows = plan(&campaign).expect("valid campaign");
    let escalating: Vec<&str> = rows
        .iter()
        .filter(|row| row.reason.starts_with("escalation:"))
        .map(|row| row.catalog.as_str())
        .collect();
    assert_eq!(escalating, ["patterns/unaffected.lx"]);
}
