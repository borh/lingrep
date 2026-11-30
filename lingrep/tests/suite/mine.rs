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

#[test]
fn mine_pools_support_and_rebases_units_before_filtering() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let artifacts = [
        root.join("first.lingcorpus"),
        root.join("second.lingcorpus"),
    ];
    let first_input = root.join("first.conllu");
    let second_input = root.join("second.conllu");
    write_trees(&first_input);
    fs::write(
        &second_input,
        "# newdoc id = first\n1\tx\ta\tNOUN\t_\t_\t0\troot\t_\t_\n\n\
         # newdoc id = second\n1\tx\tc\tNOUN\t_\t_\t0\troot\t_\t_\n",
    )
    .unwrap();
    for (input, artifact) in [first_input, second_input].iter().zip(&artifacts) {
        assert_success(
            &lingrep_without_dictionary()
                .args(["corpus", "build", "--input-format", "conllu", "--output"])
                .arg(artifact)
                .arg(input)
                .output()
                .unwrap(),
        );
    }
    let run = |name: &str,
               sources: &[std::path::PathBuf],
               support: &str,
               include: Option<&Path>,
               maps: &[std::path::PathBuf]| {
        let bundle = root.join(name);
        let mut command = lingrep_without_dictionary();
        command.args(["--json", "mine"]);
        for artifact in sources {
            command.arg("--corpus").arg(artifact);
        }
        command
            .args([
                "--attribute",
                "lemma",
                "--max-width",
                "3",
                "--bitmaps",
                "--min-support",
                support,
            ])
            .arg("--output")
            .arg(&bundle);
        if let Some(include) = include {
            command.arg("--include-units").arg(include);
        }
        for map in maps {
            command.arg("--unit-map").arg(map);
        }
        (bundle, command.output().unwrap())
    };
    let mut expected = Patterns::new();
    for (index, (source, offset)) in artifacts.iter().zip([0, 3]).enumerate() {
        let (bundle, output) = run(
            &format!("single-{index}"),
            std::slice::from_ref(source),
            "1",
            None,
            &[],
        );
        assert_success(&output);
        for (values, (occurrences, units)) in read_bundle(&bundle) {
            let (pooled_count, pooled_units) = expected.entry(values).or_default();
            *pooled_count += occurrences;
            pooled_units.extend(units.into_iter().map(|unit| unit + offset));
        }
    }
    let (pooled, output) = run("pooled", &artifacts, "1", None, &[]);
    assert_success(&output);
    assert_eq!(read_bundle(&pooled), expected);
    let manifest = &parse_jsonl(&output.stdout)[0]["data"];
    assert_eq!(manifest["unit_count"], 5);
    assert_eq!(manifest["corpora"][1]["first_unit"], 3);
    assert_eq!(manifest["corpora"][1]["first_document"], 3);

    let (filtered, output) = run("min-support", &artifacts, "3", None, &[]);
    assert_success(&output);
    expected.retain(|_, (_, units)| units.len() >= 3);
    assert_eq!(read_bundle(&filtered), expected);
    assert_eq!(expected.keys().collect::<Vec<_>>(), [&vec!["a".to_owned()]]);

    let include = root.join("include.jsonl");
    fs::write(&include, "3\n4\n").unwrap();
    let (restricted, output) = run("restricted", &artifacts, "1", Some(&include), &[]);
    assert_success(&output);
    assert_eq!(
        read_bundle(&restricted),
        BTreeMap::from([
            (vec!["a".into()], (1, BTreeSet::from([3]))),
            (vec!["c".into()], (1, BTreeSet::from([4]))),
        ]),
    );
    let manifest = &parse_jsonl(&output.stdout)[0]["data"];
    assert_eq!(manifest["unit_count"], 5);
    assert_eq!(manifest["included_units"]["count"], 2);
    assert_eq!(manifest["sentences"], 2);
    fs::write(&include, "5\n").unwrap();
    let (invalid, output) = run("invalid-units", &artifacts, "1", Some(&include), &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(!invalid.exists());

    let maps = [root.join("first-map.jsonl"), root.join("second-map.jsonl")];
    for ((artifact, map), rows) in artifacts.iter().zip(&maps).zip(["0\n0\n1\n", "1\n0\n"]) {
        let manifest: Value =
            serde_json::from_slice(&fs::read(artifact.join("manifest.json")).unwrap()).unwrap();
        fs::write(
            map,
            format!(
                "{}\n{rows}",
                json!({
                    "analysis_identity": manifest["analysis_identity"], "unit_count": 2,
                })
            ),
        )
        .unwrap();
    }
    fs::write(&include, "3\n0\n3\n").unwrap();
    let (mapped, output) = run("pooled-mapped", &artifacts, "2", Some(&include), &maps);
    assert_success(&output);
    assert_eq!(
        fs::read(mapped.join("units.u32le")).unwrap(),
        [0u32, 0, 1, 3, 2].map(u32::to_le_bytes).concat(),
    );
    assert_eq!(
        read_bundle(&mapped),
        BTreeMap::from([(vec!["a".into()], (5, BTreeSet::from([0, 3])))]),
    );
    let manifest = &parse_jsonl(&output.stdout)[0]["data"];
    assert_eq!(manifest["unit_count"], 4);
    assert_eq!(manifest["included_units"]["count"], 2);
    assert_eq!(manifest["sentences"], 4);
}

#[test]
fn mixed_and_fixed_mining_share_the_same_projected_windows() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let artifact = root.join("input.lingcorpus");
    let input = root.join("input.conllu");
    write_trees(&input);
    let source = fs::read_to_string(&input)
        .unwrap()
        .replace("4\tx\t_\tNOUN", "4\tx\tNOUN\tNOUN")
        .replace("1\tx\t_\tNOUN", "1\tx\tz\tNOUN");
    fs::write(&input, source).unwrap();
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(&input)
            .output()
            .unwrap(),
    );
    let manifest: Value =
        serde_json::from_slice(&fs::read(artifact.join("manifest.json")).unwrap()).unwrap();
    let identity = &manifest["analysis_identity"];
    let mapping = root.join("units.jsonl");
    fs::write(
        &mapping,
        format!(
            "{}\n0\n0\n1\n",
            json!({"analysis_identity": identity, "unit_count": 2})
        ),
    )
    .unwrap();
    let exclusions = root.join("exclusions.json");
    fs::write(
        &exclusions,
        json!({"analysis_identity":identity,"sentence_ordinals":[1]}).to_string(),
    )
    .unwrap();
    let values = root.join("values.jsonl");
    let run = |name: &str, attribute: &str, mixed: bool, fixed: Option<&Path>| {
        let bundle = root.join(name);
        let mut command = lingrep_without_dictionary();
        command.args([
            "--json",
            "mine",
            "--attribute",
            attribute,
            "--max-width",
            "3",
        ]);
        for _ in 0..2 {
            command
                .arg("--corpus")
                .arg(&artifact)
                .arg("--unit-map")
                .arg(&mapping)
                .arg("--exclude-sentences")
                .arg(&exclusions);
        }
        if mixed {
            command
                .args(["--lexical-attribute", "lemma", "--lexical-values"])
                .arg(&values);
        }
        if let Some(fixed) = fixed {
            command.arg("--sequences").arg(fixed);
        } else {
            command.arg("--bitmaps");
        }
        let output = command.arg("--output").arg(&bundle).output().unwrap();
        assert_success(&output);
        let manifest = parse_jsonl(&output.stdout).remove(0);
        (bundle, manifest)
    };
    fs::write(&values, "\"a\"\n\"NOUN\"\n").unwrap();
    let (mixed, mixed_manifest) = run("mixed", "upos", true, None);
    let patterns = |folder: &Path| parse_jsonl(&fs::read(folder.join("patterns.jsonl")).unwrap());
    let rows = patterns(&mixed);
    let oracle = [
        (
            0,
            vec![
                ("a", true),
                ("a", true),
                ("a", true),
                ("NOUN", true),
                ("NOUN", false),
            ],
        ),
        (0, vec![("a", true), ("NOUN", false)]),
        (1, vec![("NOUN", false)]),
    ];
    let mut expected = BTreeMap::<_, BTreeMap<u32, u64>>::new();
    for offset in [0, 2] {
        for (unit, words) in &oracle {
            for start in 0..words.len() {
                for end in start + 1..=words.len().min(start + 3) {
                    let window = &words[start..end];
                    let values = window
                        .iter()
                        .map(|(value, _)| value.to_string())
                        .collect::<Vec<_>>();
                    let mask = window
                        .iter()
                        .enumerate()
                        .fold(0, |mask, (position, (_, lexical))| {
                            mask | (u8::from(*lexical) << position)
                        });
                    *expected
                        .entry((values, mask))
                        .or_default()
                        .entry(unit + offset)
                        .or_default() += 1;
                }
            }
        }
    }
    let bitmaps = fs::read(mixed.join("support.roaring")).unwrap();
    let mut expected_fixed = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let values = serde_json::from_value(row["values"].clone()).unwrap();
        let mask = serde_json::from_value(row["lexical_mask"].clone()).unwrap();
        let counts = expected.remove(&(values, mask)).unwrap();
        assert_eq!(row["occurrences"], counts.values().sum::<u64>());
        assert_eq!(row["support"], counts.len());
        let start = row["bitmap"]["offset"].as_u64().unwrap() as usize;
        let end = start + row["bitmap"]["bytes"].as_u64().unwrap() as usize;
        let bitmap = roaring::RoaringBitmap::deserialize_from(&bitmaps[start..end]).unwrap();
        assert_eq!(
            bitmap.iter().collect::<Vec<_>>(),
            counts.keys().copied().collect::<Vec<_>>()
        );
        for (unit, count) in counts {
            expected_fixed.push(json!({"sequence_id":index+1,"unit":unit,"count":count}));
        }
    }
    assert!(expected.is_empty());

    let fixed = root.join("sequences.jsonl");
    let mut list = String::from("{\"values\":[\"absent\"],\"lexical_mask\":0}\n");
    for row in &rows {
        list.push_str(&format!("{row}\n"));
    }
    fs::write(&fixed, list).unwrap();
    let (counts, count_manifest) = run("counts", "upos", true, Some(&fixed));
    let counts = fs::read(counts.join("unit_counts.jsonl")).unwrap();
    assert_eq!(parse_jsonl(&counts), expected_fixed);
    assert_eq!(
        count_manifest["data"]["components"]["unit_counts.jsonl"]["blake3"],
        blake3::hash(&counts).to_hex().as_str()
    );
    assert_eq!(
        count_manifest["data"]["sequence_list"]["count"],
        rows.len() + 1
    );

    fs::write(&values, "").unwrap();
    let (mixed_empty, empty_manifest) = run("mixed-empty", "upos", true, None);
    let (plain, plain_manifest) = run("plain", "upos", false, None);
    let mut empty_rows = patterns(&mixed_empty);
    for row in &mut empty_rows {
        assert_eq!(row["lexical_mask"], 0);
        row.as_object_mut().unwrap().remove("lexical_mask");
    }
    assert_eq!(empty_rows, patterns(&plain));
    fs::write(&values, "\"a\"\n\"b\"\n\"NOUN\"\n\"z\"\n").unwrap();
    let (mixed_all, _) = run("mixed-all", "upos", true, None);
    let (plain_lemma, _) = run("lemma", "lemma", false, None);
    let mut all_rows = patterns(&mixed_all);
    for row in &mut all_rows {
        assert_eq!(
            row["lexical_mask"],
            (1 << row["values"].as_array().unwrap().len()) - 1
        );
        row.as_object_mut().unwrap().remove("lexical_mask");
    }
    assert_eq!(all_rows, patterns(&plain_lemma));
    assert_ne!(
        mixed_manifest["data"]["selection_identity"],
        empty_manifest["data"]["selection_identity"]
    );
    assert_ne!(
        empty_manifest["data"]["selection_identity"],
        plain_manifest["data"]["selection_identity"]
    );
}

#[test]
fn mixed_mining_selects_only_listed_part_of_speech_and_lemma_pairs() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let input = root.join("input.conllu");
    let artifact = root.join("input.lingcorpus");
    fs::write(
        &input,
        concat!(
            "1\tが\tが\tADP\t助詞\t_\t0\troot\t_\t_\n",
            "2\tが\tが\tCCONJ\t接続詞\t_\t1\tdep\t_\t_\n",
            "3\tつ\tつ\tNOUN\t接尾辞\t_\t1\tdep\t_\t_\n",
        ),
    )
    .unwrap();
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(input)
            .output()
            .unwrap(),
    );
    let values = root.join("values.jsonl");
    let run = |name: &str, by: Option<&str>| {
        let bundle = root.join(name);
        let mut command = lingrep_without_dictionary();
        command
            .args(["--json", "mine", "--attribute", "xpos", "--max-width", "1"])
            .arg("--corpus")
            .arg(&artifact)
            .args(["--lexical-attribute", "lemma", "--lexical-values"])
            .arg(&values);
        if let Some(by) = by {
            command.args(["--lexical-by", by]);
        }
        let output = command.arg("--output").arg(&bundle).output().unwrap();
        assert_success(&output);
        let rows = parse_jsonl(&fs::read(bundle.join("patterns.jsonl")).unwrap());
        (parse_jsonl(&output.stdout).remove(0), rows)
    };
    fs::write(&values, "[\"助詞\",\"が\"]\n").unwrap();
    let (pairs, rows) = run("pairs", Some("xpos"));
    let (different_key, nonmatching) = run("different-key", Some("upos"));
    assert_ne!(
        pairs["data"]["selection_identity"],
        different_key["data"]["selection_identity"]
    );
    assert_eq!(
        nonmatching
            .iter()
            .map(|row| row["lexical_mask"].as_u64().unwrap())
            .sum::<u64>(),
        0
    );
    let (_, unqualified) = {
        fs::write(&values, "\"が\"\n").unwrap();
        run("strings", None)
    };
    assert_eq!(pairs["data"]["lexical_projection"]["by"], "xpos");
    let counts = |rows: Vec<Value>| {
        rows.into_iter()
            .map(|row| {
                (
                    (
                        row["values"][0].as_str().unwrap().to_owned(),
                        row["lexical_mask"].as_u64().unwrap(),
                    ),
                    row["occurrences"].as_u64().unwrap(),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        counts(rows),
        BTreeMap::from([
            (("が".to_owned(), 1), 1),
            (("接続詞".to_owned(), 0), 1),
            (("接尾辞".to_owned(), 0), 1),
        ])
    );
    assert_eq!(counts(unqualified)[&("が".to_owned(), 1)], 2);
}

#[test]
fn mine_significance_preserves_strata_and_calibrates_maxima() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let input = root.join("source.conllu");
    let artifact = root.join("source.lingcorpus");
    let bundle = root.join("mine");
    write_trees(&input);
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(input)
            .output()
            .unwrap(),
    );
    let mined = lingrep_without_dictionary()
        .args([
            "--json",
            "mine",
            "--attribute",
            "lemma",
            "--max-width",
            "1",
            "--bitmaps",
            "--corpus",
        ])
        .arg(artifact)
        .arg("--output")
        .arg(&bundle)
        .output()
        .unwrap();
    assert_success(&mined);
    let identity = &parse_jsonl(&mined.stdout)[0]["data"]["selection_identity"];
    let units = root.join("labels.jsonl");
    fs::write(&units, format!(
        "{}\n{{\"unit\":0,\"label\":\"a\",\"stratum\":\"pair\"}}\n{{\"unit\":1,\"label\":\"b\",\"stratum\":\"pair\"}}\n{{\"unit\":2,\"label\":\"a\",\"stratum\":\"singleton\"}}\n",
        json!({"selection_identity": identity}))).unwrap();
    let run = |folder: &Path, workers: &str| {
        lingrep_without_dictionary()
            .args(["--json", "mine-significance", "--bundle"])
            .arg(&bundle)
            .arg("--unit-labels")
            .arg(&units)
            .args([
                "--permutations",
                "99",
                "--seed",
                "827",
                "--alpha",
                "0.1",
                "--workers",
                workers,
                "--output",
            ])
            .arg(folder)
            .output()
            .unwrap()
    };
    let first = root.join("single");
    let second = root.join("parallel");
    assert_success(&run(&first, "1"));
    assert_success(&run(&second, "4"));
    for path in ["manifest.json", "observed.jsonl", "permutations.jsonl"] {
        assert_eq!(
            fs::read(first.join(path)).unwrap(),
            fs::read(second.join(path)).unwrap()
        );
    }
    let maxima = parse_jsonl(&fs::read(first.join("permutations.jsonl")).unwrap());
    let reference = b"101100101011010101110011001011110100011111001100010010010111010011111110011110010111000100010101110";
    assert_eq!(maxima.len(), reference.len());
    for (permutation, (row, &first_label)) in maxima.iter().zip(reference).enumerate() {
        let z = if first_label == b'1' { 1.0 } else { -1.0 };
        assert_eq!(
            *row,
            json!({"permutation": permutation, "by_label": [z, -z], "overall": 1.0})
        );
    }
    let observed = parse_jsonl(&fs::read(first.join("observed.jsonl")).unwrap());
    assert_eq!(observed.len(), 3);
    for row in &observed[..2] {
        assert_eq!(
            row["scores"],
            json!([{"present":1,"z":null,"p":1.0},{"present":1,"z":null,"p":1.0}])
        );
    }
    let scores = observed[2]["scores"].as_array().unwrap();
    assert_eq!(scores[0]["present"], 1);
    assert_eq!(scores[0]["z"], 1.0);
    assert_eq!(scores[1]["present"], 0);
    assert_eq!(scores[1]["z"], -1.0);
    assert!((scores[0]["p"].as_f64().unwrap() - 0.158_655_253_931_457).abs() < 1e-12);
    assert!((scores[1]["p"].as_f64().unwrap() - 0.841_344_746_068_543).abs() < 1e-12);
    assert_eq!(
        parse_jsonl(&fs::read(first.join("manifest.json")).unwrap())[0]["critical_overall"],
        1.0
    );

    let pearson = root.join("pearson");
    let output = lingrep_without_dictionary()
        .args(["--json", "mine-significance", "--bundle"])
        .arg(&bundle)
        .arg("--unit-labels")
        .arg(&units)
        .args([
            "--statistic",
            "pearson-iii",
            "--permutations",
            "99",
            "--alpha",
            "0.1",
            "--output",
        ])
        .arg(&pearson)
        .output()
        .unwrap();
    assert_success(&output);
    let scores = parse_jsonl(&fs::read(pearson.join("observed.jsonl")).unwrap());
    let manifest = parse_jsonl(&output.stdout).remove(0);
    assert_eq!(
        manifest["statistic"],
        "stratified_hypergeometric_pearson_iii"
    );
    assert_eq!(scores[2]["scores"][0]["score"], 0.0);
    assert_eq!(scores[2]["scores"][0]["p"], 1.0);
    assert_eq!(
        scores[2]["scores"][0]["maximum_score"],
        scores[2]["scores"][0]["score"]
    );
    assert_eq!(manifest["testability_cut"], 0.0);
    assert_eq!(manifest["testable_by_label"], json!([3, 3]));
    assert_eq!(manifest["critical_overall"], 0.0);

    fs::write(bundle.join("support.roaring"), b"altered").unwrap();
    let invalid = root.join("invalid");
    assert!(!run(&invalid, "1").status.success());
    assert!(!invalid.exists());
}

#[test]
fn an_unreadable_mining_input_is_reported_with_its_path() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let input = root.join("source.conllu");
    let artifact = root.join("source.lingcorpus");
    let bundle = root.join("mine");
    let missing = root.join("absent.jsonl");
    write_trees(&input);
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(input)
            .output()
            .unwrap(),
    );
    let mine = |output: &Path, unit_map: Option<&Path>| {
        let mut command = lingrep_without_dictionary();
        command
            .args(["mine", "--attribute", "lemma", "--max-width", "1"])
            .args(["--bitmaps", "--corpus"])
            .arg(&artifact)
            .arg("--output")
            .arg(output);
        if let Some(unit_map) = unit_map {
            command.arg("--unit-map").arg(unit_map);
        }
        command.output().unwrap()
    };
    let significance = |bundle: &Path| {
        lingrep_without_dictionary()
            .args(["mine-significance", "--permutations", "9", "--bundle"])
            .arg(bundle)
            .arg("--unit-labels")
            .arg(&missing)
            .arg("--output")
            .arg(root.join("significance"))
            .output()
            .unwrap()
    };
    assert_success(&mine(&bundle, None));

    let absent_bundle = root.join("absent-bundle");
    for (output, path) in [
        (mine(&root.join("mapped"), Some(&missing)), &missing),
        (significance(&absent_bundle), &absent_bundle),
        (significance(&bundle), &missing),
    ] {
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(&path.display().to_string()), "{stderr}");
    }
}
