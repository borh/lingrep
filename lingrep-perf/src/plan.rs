//! Computes per-catalog measurement progress and remaining blocks from a campaign file.
//!
//! Combines tier minimum coverage with per-catalog escalation from the current adjudication.

use std::collections::BTreeSet;

use crate::campaign::{
    Adjudication, Campaign, Coverage, Refusal, StreamOutcome, Verdict, adjudicate,
    calibration_effect, progress, required_coverage,
};

/// Per-catalog measurement progress and remaining work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub catalog: String,
    /// `"blocks"` or `"screen"`.
    pub kind: &'static str,
    /// Total complete units required, including any active escalation.
    pub required: usize,
    /// Complete units with all runs recorded.
    pub complete: usize,
    /// Runs recorded in the current incomplete unit; nonzero indicates a block to resume.
    pub partial_runs: usize,
    /// Next `(block, order)` index and run count (`2` for block 0 of a screen-pair catalog, `4` otherwise).
    pub next_block: usize,
    pub next_order: usize,
    pub next_width: usize,
    /// Reason `required` has its current value.
    pub reason: &'static str,
}

impl Row {
    /// Returns `true` when more complete units are required or an incomplete unit has partial runs.
    #[must_use]
    pub fn outstanding(&self) -> bool {
        self.complete < self.required || self.partial_runs > 0
    }
}

fn next_rung(ladder: &[usize], blocks: usize) -> Option<usize> {
    ladder.iter().copied().find(|rung| *rung > blocks)
}

/// Computes per-catalog measurement rows for `campaign`.
///
/// Incomplete campaigns (missing catalogs, short coverage, or an in-progress block at
/// `progress(campaign, catalog).next.0`) are planned rather than rejected.
///
/// # Errors
/// Returns [`Refusal`] when campaign validation fails for any other reason.
pub fn plan(campaign: &Campaign) -> Result<Vec<Row>, Refusal> {
    let assessment = if campaign.manifest.calibration_wall_tolerance_pct.is_some() {
        calibration_effect(campaign).map(|_| None)
    } else {
        adjudicate(campaign).map(Some)
    };
    let result = match assessment {
        Ok(result) => result,
        Err(Refusal::CatalogNotMeasured { .. } | Refusal::CoverageShort { .. }) => None,
        Err(Refusal::UnbalancedArms { ref catalog, block })
            if progress(campaign, catalog).next.0 == block =>
        {
            None
        }
        Err(error) => return Err(error),
    };
    Ok(rows(campaign, result.as_ref()))
}

pub(crate) fn rows(campaign: &Campaign, result: Option<&Adjudication>) -> Vec<Row> {
    let manifest = &campaign.manifest;
    let escalating = result.map_or_else(BTreeSet::new, |adjudication| {
        let mut catalogs: BTreeSet<String> = adjudication
            .streams
            .iter()
            .filter(|stream| {
                matches!(
                    stream.outcome,
                    StreamOutcome::UnresolvedGuardrail | StreamOutcome::EscalateGuardrail
                )
            })
            .map(|stream| stream.catalog.clone())
            .collect();
        if adjudication.verdict == Verdict::Inconclusive {
            catalogs.insert(manifest.primary_catalog.clone());
        }
        catalogs
    });

    let mut rows = Vec::new();
    for catalog in &manifest.catalogs {
        let (kind, minimum) = match required_coverage(manifest, catalog) {
            Coverage::Blocks(count) => ("blocks", count),
            Coverage::ScreenPair => ("screen", 1),
        };
        let standing = progress(campaign, &catalog.path);
        let complete = if kind == "screen" {
            usize::from(standing.screened || standing.next.0 > 0)
        } else {
            standing.blocks
        };
        let partial_runs = standing.partial_runs;

        let escalating_here = escalating.contains(&catalog.path);
        let promoted = kind == "screen" && (standing.blocks > 0 || escalating_here);

        let (required, reason) = if escalating_here {
            let reached = if kind == "screen" {
                standing.blocks
            } else {
                complete
            };
            match next_rung(&manifest.escalation_ladder, reached) {
                Some(rung) => (rung, "escalation: this catalog blocks the verdict"),
                None => (
                    reached.max(minimum),
                    "ladder exhausted; no further blocks required",
                ),
            }
        } else if promoted {
            let rung = manifest
                .escalation_ladder
                .iter()
                .copied()
                .find(|rung| *rung >= standing.blocks)
                .unwrap_or(standing.blocks);
            (rung, "promoted from a screen; finishing its first rung")
        } else if manifest.calibration_wall_tolerance_pct.is_some() {
            (minimum, "fixed calibration sample")
        } else {
            (minimum, "tier minimum")
        };

        rows.push(Row {
            catalog: catalog.path.clone(),
            kind: if promoted { "blocks" } else { kind },
            required,
            complete: if promoted { standing.blocks } else { complete },
            partial_runs,
            next_block: standing.next.0,
            next_order: standing.next.1,
            next_width: standing.next_width,
            reason,
        });
    }
    rows
}

#[cfg(test)]
mod tests;
