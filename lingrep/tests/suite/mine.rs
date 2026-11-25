use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::support::{assert_success, lingrep_without_dictionary, parse_jsonl};

type Patterns = BTreeMap<Vec<String>, (u64, BTreeSet<u32>)>;

fn write_trees(path: &Path) {
    fs::write(
        path,
        concat!(
            "# newdoc id = first\n",
            "1\tx\ta\tNOUN\t_\t_\t0\troot\t_\t_\n",
            "2\tx\ta\tNOUN\t_\t_\t1\tdep\t_\t_\n",
            "3\tx\ta\tNOUN\t_\t_\t1\tdep\t_\t_\n",
            "4\tx\t_\tNOUN\t_\t_\t1\tdep\t_\t_\n",
            "5\tx\tb\tNOUN\t_\t_\t1\tdep\t_\t_\n\n",
            "1\tx\tignored\tNOUN\t_\t_\t0\troot\t_\t_\n\n",
            "# newdoc id = second\n",
            "1\tx\ta\tNOUN\t_\t_\t0\troot\t_\t_\n",
            "2\tx\tb\tNOUN\t_\t_\t1\tdep\t_\t_\n\n",
            "# newdoc id = missing-lemma\n",
            "1\tx\t_\tNOUN\t_\t_\t0\troot\t_\t_\n",
        ),
    )
    .expect("write CoNLL-U fixture");
}

fn brute_force(units: [u32; 3]) -> Patterns {
    let sentences = [
        (0, vec![Some("a"), Some("a"), Some("a"), None, Some("b")]),
        (1, vec![Some("a"), Some("b")]),
        (2, vec![None]),
    ];
    let mut counts: Patterns = BTreeMap::new();
    for (document, values) in sentences {
        for start in 0..values.len() {
            for end in start + 1..=values.len().min(start + 3) {
                if let Some(sequence) = values[start..end]
                    .iter()
                    .map(|value| value.map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                {
                    let (occurrences, support) = counts.entry(sequence).or_default();
                    *occurrences += 1;
                    support.insert(units[document]);
                }
            }
        }
    }
    counts
}

fn read_bundle(bundle: &Path) -> Patterns {
    let rows = parse_jsonl(&fs::read(bundle.join("patterns.jsonl")).expect("read pattern rows"));
    let bitmaps = fs::read(bundle.join("support.roaring")).expect("read support component");
    let mut last_end = 0usize;
    let mut patterns = Patterns::new();
    for row in rows {
        let values =
            serde_json::from_value::<Vec<String>>(row["values"].clone()).expect("sequence values");
        assert!(
            patterns
                .last_key_value()
                .is_none_or(|(previous, _)| previous < &values)
        );
        let reference = &row["bitmap"];
        let start = reference["offset"].as_u64().expect("bitmap offset") as usize;
        let end = start + reference["bytes"].as_u64().expect("bitmap size") as usize;
        assert_eq!(start, last_end);
        let bitmap = roaring::RoaringBitmap::deserialize_from(&bitmaps[start..end])
            .expect("portable bitmap");
        assert_eq!(bitmap.serialized_size(), end - start);
        assert_eq!(bitmap.len(), row["support"].as_u64().expect("unit count"));
        assert!(
            patterns
                .insert(
                    values,
                    (
                        row["occurrences"].as_u64().expect("occurrence count"),
                        bitmap.into_iter().collect()
                    ),
                )
                .is_none()
        );
        last_end = end;
    }
    assert_eq!(last_end, bitmaps.len());
    patterns
}

#[test]
fn mine_counts_overlapping_sequences_and_distinct_support_units() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input.conllu");
    let artifact = temp.path().join("input.lingcorpus");
    write_trees(&input);
    let built = lingrep_without_dictionary()
        .args(["corpus", "build", "--input-format", "conllu", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert_success(&built);
    let artifact_manifest: Value =
        serde_json::from_slice(&fs::read(artifact.join("manifest.json")).unwrap()).unwrap();
    let identity = &artifact_manifest["analysis_identity"];
    let exclusions = temp.path().join("exclusions.json");
    fs::write(
        &exclusions,
        json!({"analysis_identity": identity, "sentence_ordinals": [1]}).to_string(),
    )
    .unwrap();
    let mapping = temp.path().join("units.jsonl");
    fs::write(
        &mapping,
        format!(
            "{}\n0\n0\n1\n",
            json!({"analysis_identity": identity, "unit_count": 2})
        ),
    )
    .unwrap();

    let run = |bundle: &Path, workers: &str, map: Option<&Path>, support: &str, bitmaps: bool| {
        let mut command = lingrep_without_dictionary();
        command
            .args(["--json", "mine", "--corpus"])
            .arg(&artifact)
            .args([
                "--attribute",
                "lemma",
                "--max-width",
                "3",
                "--workers",
                workers,
                "--min-support",
                support,
                "--exclude-sentences",
            ])
            .arg(&exclusions)
            .arg("--output")
            .arg(bundle);
        if let Some(map) = map {
            command.arg("--unit-map").arg(map);
        }
        if bitmaps {
            command.arg("--bitmaps");
        }
        command.output().unwrap()
    };
    let documents = temp.path().join("documents");
    let parallel = temp.path().join("parallel");
    let mapped = temp.path().join("mapped");
    let filtered = temp.path().join("filtered");
    assert_success(&run(&documents, "1", None, "1", true));
    assert_success(&run(&parallel, "4", None, "1", true));
    let mapped_run = run(&mapped, "2", Some(&mapping), "1", true);
    assert_success(&mapped_run);
    assert_success(&run(&filtered, "2", None, "2", false));
    assert_eq!(read_bundle(&documents), brute_force([0, 1, 2]));
    assert_eq!(read_bundle(&mapped), brute_force([0, 0, 1]));
    for component in ["manifest.json", "patterns.jsonl", "support.roaring"] {
        assert_eq!(
            fs::read(documents.join(component)).unwrap(),
            fs::read(parallel.join(component)).unwrap()
        );
    }
    let mapped_manifest: Value =
        serde_json::from_slice(&fs::read(mapped.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(
        parse_jsonl(&mapped_run.stdout).as_slice(),
        std::slice::from_ref(&mapped_manifest)
    );
    assert_eq!(mapped_manifest["data"]["unit_count"], 2);
    for (name, component) in mapped_manifest["data"]["components"].as_object().unwrap() {
        let content = fs::read(mapped.join(name)).unwrap();
        assert_eq!(component["bytes"], content.len());
        assert_eq!(
            component["blake3"],
            blake3::hash(&content).to_hex().as_str()
        );
    }
    assert_eq!(
        fs::read(mapped.join("units.u32le")).unwrap(),
        [0u32, 0, 1].map(u32::to_le_bytes).concat()
    );
    let filtered_rows = parse_jsonl(&fs::read(filtered.join("patterns.jsonl")).unwrap());
    assert_eq!(
        filtered_rows,
        [
            json!({"values":["a"], "occurrences":4, "support":2}),
            json!({"values":["b"], "occurrences":2, "support":2}),
        ]
    );
    assert!(!filtered.join("support.roaring").exists());

    fs::write(
        &mapping,
        format!(
            "{}\n0\n0\n0\n",
            json!({"analysis_identity": identity, "unit_count": 2})
        ),
    )
    .unwrap();
    let invalid = temp.path().join("invalid");
    let rejected = run(&invalid, "1", Some(&mapping), "1", true);
    assert_eq!(rejected.status.code(), Some(2));
    assert!(!invalid.exists());

    let existing = run(&documents, "1", None, "1", false);
    assert_eq!(existing.status.code(), Some(2));
    assert_eq!(read_bundle(&documents), brute_force([0, 1, 2]));
}
