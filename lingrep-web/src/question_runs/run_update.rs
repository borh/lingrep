//! The `update` event a question-run SSE stream sends: a `patch` of the
//! snapshot fields that changed and an `append` of the preview rows not yet
//! sent, or with `reset` the whole snapshot.

use std::collections::{BTreeMap, HashSet};

use lingrep_cli_common::protocol::diagnostic::DiagnosticEnvelope;
use serde::Serialize;
use serde_json::Value;

use super::{PreviewRow, RunPhase, RunSnapshot};

#[derive(Default, Serialize)]
pub(super) struct RunPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<RunPhase>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dataset: Option<String>,
    #[serde(rename = "where", skip_serializing_if = "Option::is_none")]
    condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    counts: Option<BTreeMap<String, u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    definitions: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    received: Option<u64>,
    version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<Option<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<Vec<DiagnosticEnvelope>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notices: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contract_run: Option<Option<Value>>,
}

#[derive(Serialize)]
pub(super) struct RunUpdate {
    id: String,
    reset: bool,
    patch: RunPatch,
    append: BTreeMap<String, Vec<PreviewRow>>,
}

impl RunUpdate {
    /// The counts of a run whose snapshot could not be projected while its
    /// search continues.
    pub(super) fn counts(id: String, counts: BTreeMap<String, u64>, version: u64) -> Self {
        Self {
            id,
            reset: false,
            patch: RunPatch {
                received: Some(counts.values().sum()),
                counts: Some(counts),
                version,
                ..RunPatch::default()
            },
            append: BTreeMap::new(),
        }
    }

    /// The last update of a run whose snapshot could not be projected after
    /// its search ended.
    pub(super) fn failed(id: String, error: String, version: u64) -> Self {
        Self {
            id,
            reset: false,
            patch: RunPatch {
                phase: Some(RunPhase::Failed),
                error: Some(Some(error)),
                version,
                ..RunPatch::default()
            },
            append: BTreeMap::new(),
        }
    }
}

fn changed<T: PartialEq + Clone>(prior: Option<&T>, next: &T) -> Option<T> {
    (prior != Some(next)).then(|| next.clone())
}

/// The update that brings a client holding `prior` to `next`. Without
/// `prior` it is a reset carrying every field and row of `next`. Rows are
/// identified by their sequence within each pattern.
pub(super) fn delta(prior: Option<&RunSnapshot>, next: &RunSnapshot) -> RunUpdate {
    let append = next
        .rows
        .iter()
        .filter_map(|(pattern, rows)| {
            let sent: HashSet<u64> = prior
                .and_then(|prior| prior.rows.get(pattern))
                .into_iter()
                .flatten()
                .map(|row| row.sequence)
                .collect();
            let added: Vec<PreviewRow> = rows
                .iter()
                .filter(|row| !sent.contains(&row.sequence))
                .cloned()
                .collect();
            (!added.is_empty()).then(|| (pattern.clone(), added))
        })
        .collect();
    RunUpdate {
        id: next.id.clone(),
        reset: prior.is_none(),
        patch: RunPatch {
            id: changed(prior.map(|p| &p.id), &next.id),
            phase: changed(prior.map(|p| &p.phase), &next.phase),
            source: changed(prior.map(|p| &p.source), &next.source),
            dataset: changed(prior.map(|p| &p.dataset), &next.dataset),
            condition: changed(prior.map(|p| &p.condition), &next.condition),
            counts: changed(prior.map(|p| &p.counts), &next.counts),
            definitions: changed(prior.map(|p| &p.definitions), &next.definitions),
            received: changed(prior.map(|p| &p.received), &next.received),
            version: next.version,
            error: changed(prior.map(|p| &p.error), &next.error),
            error_code: changed(prior.map(|p| &p.error_code), &next.error_code),
            diagnostics: changed(prior.map(|p| &p.diagnostics), &next.diagnostics),
            notices: changed(prior.map(|p| &p.notices), &next.notices),
            contract_run: changed(prior.map(|p| &p.contract_run), &next.contract_run),
        },
        append,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use super::{RunUpdate, delta};
    use crate::question_runs::{PreviewRow, RunPhase, RunSnapshot};

    fn row(sequence: u64) -> PreviewRow {
        PreviewRow::encode(sequence, &json!({"sequence": sequence})).unwrap()
    }

    fn snapshot(version: u64, rows: &[(&str, &[u64])]) -> RunSnapshot {
        RunSnapshot {
            id: "run".into(),
            phase: RunPhase::Running,
            source: "p := [].".into(),
            dataset: "default".into(),
            condition: String::new(),
            counts: rows
                .iter()
                .map(|(pattern, rows)| ((*pattern).to_owned(), rows.len() as u64))
                .collect(),
            rows: rows
                .iter()
                .map(|(pattern, rows)| {
                    (
                        (*pattern).to_owned(),
                        rows.iter().copied().map(row).collect(),
                    )
                })
                .collect(),
            definitions: vec!["p".into(), "q".into()],
            received: 0,
            version,
            error: None,
            error_code: None,
            diagnostics: Vec::new(),
            notices: Vec::new(),
            contract_run: Some(json!({"analysis_identity": "a"})),
        }
    }

    fn wire(update: &RunUpdate) -> Value {
        serde_json::to_value(update).unwrap()
    }

    #[test]
    fn preview_rows_keep_nested_values_and_escaped_text_in_both_resets_and_appends() {
        let mut next = snapshot(2, &[("p", &[0, 2])]);
        let value = json!({
            "sequence": 2, "surface": "猫\n「犬」\"",
            "tokens": [{"attributes": {"text": "猫", "dep.enhanced": ["nsubj", "obj"]}}],
            "captures": [{"name": "subject", "span": {"start": 1, "end": 2}}]
        });
        next.rows.get_mut("p").unwrap()[1] = PreviewRow::encode(2, &value).unwrap();
        for rows in [
            &next.rows["p"][..0],
            &next.rows["p"][1..],
            &next.rows["p"][..],
        ] {
            assert_eq!(
                PreviewRow::array_bytes(rows),
                serde_json::to_vec(rows).unwrap().len()
            );
        }
        let prior = snapshot(1, &[("p", &[0])]);
        for previous in [None, Some(&prior)] {
            let update = delta(previous, &next);
            let encoded = serde_json::to_string(&update).unwrap();
            let event: Value = serde_json::from_str(&encoded).unwrap();
            assert_eq!(
                event["append"]["p"].as_array().unwrap().last(),
                Some(&value)
            );
        }
    }

    #[test]
    fn without_a_prior_snapshot_the_update_resets_every_field_and_row() {
        let next = snapshot(4, &[("p", &[0, 2]), ("q", &[])]);
        assert_eq!(
            wire(&delta(None, &next)),
            json!({
                "id": "run",
                "reset": true,
                "patch": {
                    "id": "run", "phase": "running", "source": "p := [].", "dataset": "default",
                    "where": "", "counts": {"p": 2, "q": 0}, "definitions": ["p", "q"],
                    "received": 0, "version": 4,
                    "error": null, "error_code": null, "diagnostics": [], "notices": [],
                    "contract_run": {"analysis_identity": "a"}
                },
                "append": {"p": [{"sequence": 0}, {"sequence": 2}]}
            })
        );
    }

    #[test]
    fn a_patch_carries_the_version_and_only_the_fields_that_differ() {
        let prior = snapshot(4, &[("p", &[0])]);
        let mut next = snapshot(5, &[("p", &[0])]);
        assert_eq!(
            wire(&delta(Some(&prior), &next)),
            json!({"id": "run", "reset": false, "patch": {"version": 5}, "append": {}})
        );
        next.phase = RunPhase::Failed;
        next.error = Some("stopped".into());
        next.contract_run = None;
        assert_eq!(
            wire(&delta(Some(&prior), &next))["patch"],
            json!({"phase": "failed", "version": 5, "error": "stopped", "contract_run": null})
        );
    }

    #[test]
    fn an_append_holds_each_patterns_rows_whose_sequence_was_not_sent() {
        let prior = snapshot(1, &[("p", &[0, 2]), ("q", &[1])]);
        let next = snapshot(2, &[("p", &[0, 2, 4]), ("q", &[1]), ("r", &[3])]);
        let update = wire(&delta(Some(&prior), &next));
        assert_eq!(
            update["append"],
            json!({"p": [{"sequence": 4}], "r": [{"sequence": 3}]})
        );
        assert_eq!(update["patch"]["counts"], json!({"p": 3, "q": 1, "r": 1}));
    }

    #[test]
    fn a_failed_or_counted_update_patches_only_its_own_fields() {
        assert_eq!(
            wire(&RunUpdate::failed("run".into(), "gone".into(), 9)),
            json!({"id": "run", "reset": false, "patch": {"phase": "failed", "version": 9, "error": "gone"}, "append": {}})
        );
        assert_eq!(
            wire(&RunUpdate::counts(
                "run".into(),
                BTreeMap::from([("p".into(), 2), ("q".into(), 3)]),
                9
            )),
            json!({"id": "run", "reset": false, "patch": {"counts": {"p": 2, "q": 3}, "received": 5, "version": 9}, "append": {}})
        );
    }
}
