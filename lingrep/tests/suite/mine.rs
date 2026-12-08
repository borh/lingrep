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

#[test]
fn tuple_and_gap_counts_match_position_subsets() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input.conllu");
    let artifact = temp.path().join("input.lingcorpus");
    write_trees(&input);
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(&input)
            .output()
            .unwrap(),
    );
    let sentences: &[(u32, &[Option<&str>])] = &[
        (0, &[Some("a"), Some("a"), Some("a"), None, Some("b")]),
        (0, &[Some("ignored")]),
        (1, &[Some("a"), Some("b")]),
        (2, &[None]),
    ];
    for gap in [0usize, 1, 3] {
        let run = |bundle: &Path, list: Option<&Path>| {
            let mut command = lingrep_without_dictionary();
            command
                .args(["--json", "mine", "--corpus"])
                .arg(&artifact)
                .args([
                    "--attribute",
                    "upos",
                    "--attribute",
                    "lemma",
                    "--max-width",
                    "3",
                    "--max-gap",
                    &gap.to_string(),
                    "--output",
                ])
                .arg(bundle);
            if let Some(list) = list {
                command.arg("--sequences").arg(list);
            } else {
                command.arg("--bitmaps");
            }
            command.output().unwrap()
        };
        let mut expected = BTreeMap::<Vec<Vec<&str>>, BTreeMap<u32, u64>>::new();
        for &(unit, words) in sentences {
            for subset in 1usize..1 << words.len() {
                let positions = (0..words.len())
                    .filter(|index| subset & (1 << index) != 0)
                    .collect::<Vec<_>>();
                if positions.len() > 3
                    || positions.windows(2).any(|pair| pair[1] - pair[0] > gap + 1)
                {
                    continue;
                }
                if let Some(key) = positions
                    .iter()
                    .map(|&index| words[index].map(|lemma| vec!["NOUN", lemma]))
                    .collect::<Option<Vec<_>>>()
                {
                    *expected.entry(key).or_default().entry(unit).or_default() += 1;
                }
            }
        }
        let bundle = temp.path().join(format!("gap-{gap}"));
        assert_success(&run(&bundle, None));
        let pattern_bytes = fs::read(bundle.join("patterns.jsonl")).unwrap();
        let rows = parse_jsonl(&pattern_bytes);
        let bitmaps = fs::read(bundle.join("support.roaring")).unwrap();
        assert_eq!(rows.len(), expected.len());
        let mut verified = BTreeSet::new();
        let mut per_unit = Vec::new();
        for (id, row) in rows.iter().enumerate() {
            let values = serde_json::from_value::<Vec<Vec<String>>>(row["values"].clone()).unwrap();
            let key = values
                .iter()
                .map(|token| token.iter().map(String::as_str).collect())
                .collect::<Vec<Vec<_>>>();
            let units = &expected[&key];
            assert!(verified.insert(row["values"].to_string()));
            assert_eq!(row["occurrences"], json!(units.values().sum::<u64>()));
            assert_eq!(row["support"], json!(units.len()));
            let offset = row["bitmap"]["offset"].as_u64().unwrap() as usize;
            let size = row["bitmap"]["bytes"].as_u64().unwrap() as usize;
            let bitmap =
                roaring::RoaringBitmap::deserialize_from(&bitmaps[offset..offset + size]).unwrap();
            assert_eq!(
                bitmap.into_iter().collect::<Vec<_>>(),
                units.keys().copied().collect::<Vec<_>>()
            );
            per_unit.extend(
                units.iter().map(
                    |(&unit, &count)| json!({"sequence_id": id, "unit": unit, "count": count}),
                ),
            );
        }
        if gap == 0 {
            let authored = lingrep_without_dictionary()
                .args([
                    "--json",
                    "matches",
                    "--pattern",
                    "pair := [upos=NOUN & lemma=a] [upos=NOUN & lemma=a].",
                    "--corpus",
                ])
                .arg(&artifact)
                .args(["--limit", "all"])
                .output()
                .unwrap();
            assert_success(&authored);
            let count = parse_jsonl(&authored.stdout)
                .iter()
                .filter(|row| row["type"] == "match")
                .count();
            let pair = rows
                .iter()
                .find(|row| row["values"] == json!([["NOUN", "a"], ["NOUN", "a"]]))
                .unwrap();
            assert_eq!(pair["occurrences"], json!(count));
            assert_eq!(count, 2);
        }
        if gap == 1 {
            check_mined_significance(temp.path(), &bundle);
        }
        let list = temp.path().join(format!("selected-{gap}.jsonl"));
        fs::write(&list, pattern_bytes).unwrap();
        let counted = temp.path().join(format!("counted-{gap}"));
        assert_success(&run(&counted, Some(&list)));
        assert_eq!(
            parse_jsonl(&fs::read(counted.join("unit_counts.jsonl")).unwrap()),
            per_unit
        );
    }
}

#[test]
fn lexical_tuple_mining_matches_position_subsets_and_counts_discovered_rows() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input.conllu");
    let artifact = temp.path().join("input.lingcorpus");
    let lexical = temp.path().join("lexical.jsonl");
    fs::write(&lexical, "[\"PART\",\"to\"]\n[\"PART\",\"go\"]\n").unwrap();
    let sentences = [
        [
            "go", "go", "to", "run", "to", "go", "run", "run", "to", "go",
        ],
        [
            "to", "to", "go", "go", "run", "go", "run", "go", "run", "to",
        ],
    ];
    let mut rows = String::new();
    for (unit, words) in sentences.iter().enumerate() {
        rows.push_str(&format!("# newdoc id = {unit}\n"));
        for (index, &word) in words.iter().enumerate() {
            let pos = if word == "to" || (index == 0 && word == "go") {
                "PART"
            } else {
                "VERB"
            };
            let xpos = if pos == "PART" { "_" } else { "INF" };
            let (head, rel) = if index == 0 { (0, "root") } else { (1, "dep") };
            rows.push_str(&format!(
                "{}\t{word}\t{word}\t{pos}\t{xpos}\t_\t{head}\t{rel}\t_\t_\n",
                index + 1
            ));
        }
        rows.push('\n');
    }
    fs::write(&input, rows).unwrap();
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(&input)
            .output()
            .unwrap(),
    );

    for (gap, width) in [(0, 8), (2, 4)] {
        let run = |bundle: &Path, list: Option<&Path>| {
            let mut command = lingrep_without_dictionary();
            command
                .args(["--json", "mine", "--corpus"])
                .arg(&artifact)
                .args([
                    "--attribute",
                    "upos",
                    "--attribute",
                    "xpos",
                    "--lexical-attribute",
                    "lemma",
                    "--lexical-by",
                    "upos",
                    "--lexical-values",
                ])
                .arg(&lexical)
                .args([
                    "--max-width",
                    &width.to_string(),
                    "--max-gap",
                    &gap.to_string(),
                    "--output",
                ])
                .arg(bundle);
            if let Some(list) = list {
                command.arg("--sequences").arg(list);
            }
            command.output().unwrap()
        };

        let mut expected = BTreeMap::<(String, u8), BTreeMap<u32, u64>>::new();
        for (unit, words) in sentences.iter().enumerate() {
            for subset in 1usize..1 << words.len() {
                let positions = (0..words.len())
                    .filter(|index| subset & (1 << index) != 0)
                    .collect::<Vec<_>>();
                if positions.len() > width
                    || positions.windows(2).any(|pair| pair[1] - pair[0] > gap + 1)
                {
                    continue;
                }
                let mut mask = 0;
                let values = positions
                    .iter()
                    .enumerate()
                    .map(|(position, &index)| {
                        let word = words[index];
                        if word == "to" || (index == 0 && word == "go") {
                            mask |= 1 << position;
                            json!(word)
                        } else {
                            json!(["VERB", "INF"])
                        }
                    })
                    .collect::<Vec<_>>();
                *expected
                    .entry((json!(values).to_string(), mask))
                    .or_default()
                    .entry(unit as u32)
                    .or_default() += 1;
            }
        }
        let bundle = temp.path().join(format!("mixed-{gap}"));
        let result = run(&bundle, None);
        assert_success(&result);
        assert_eq!(
            parse_jsonl(&result.stdout)[0]["data"]["value_encoding"],
            "utf8_tuple_array_with_lexical_mask"
        );
        let list = bundle.join("patterns.jsonl");
        let rows = parse_jsonl(&fs::read(&list).unwrap());
        assert_eq!(rows.len(), expected.len());
        if gap == 0 {
            assert!(rows.iter().any(|row| {
                row["values"].as_array().unwrap().len() == 8
                    && row["lexical_mask"].as_u64().unwrap() & 128 != 0
            }));
        }
        let mut per_unit = Vec::new();
        for (id, row) in rows.iter().enumerate() {
            let mask = row["lexical_mask"].as_u64().unwrap() as u8;
            let units = expected.remove(&(row["values"].to_string(), mask)).unwrap();
            assert_eq!(row["occurrences"], json!(units.values().sum::<u64>()));
            assert_eq!(row["support"], json!(units.len()));
            per_unit.extend(
                units
                    .into_iter()
                    .map(|(unit, count)| json!({"sequence_id": id, "unit": unit, "count": count})),
            );
        }
        assert!(expected.is_empty());
        let counted = temp.path().join(format!("counted-mixed-{gap}"));
        assert_success(&run(&counted, Some(&list)));
        assert_eq!(
            parse_jsonl(&fs::read(counted.join("unit_counts.jsonl")).unwrap()),
            per_unit
        );

        let malformed = temp.path().join("wrong-mask.jsonl");
        fs::write(
            &malformed,
            "{\"values\":[[\"VERB\",\"INF\"]],\"lexical_mask\":1}\n",
        )
        .unwrap();
        let rejected = temp.path().join("rejected");
        let result = run(&rejected, Some(&malformed));
        assert!(!result.status.success());
        assert!(!rejected.exists());
        assert!(String::from_utf8_lossy(&result.stderr).contains("lexical_mask"));
    }
}

const CLASSED_CONLLU: &str = concat!(
    "# newdoc id = d0\n",
    "1\tx\tthe\tDET\tDT\t_\t0\troot\t_\t_\n",
    "2\tx\tcat\tNOUN\tNN\t_\t1\tdep\t_\t_\n",
    "3\tx\trun\tVERB\tVB\t_\t1\tdep\t_\t_\n",
    "4\tx\trun\tNOUN\tNN\t_\t1\tdep\t_\t_\n",
    "5\tx\ta\tDET\tDT\t_\t1\tdep\t_\t_\n",
    "6\tx\tdog\tNOUN\tNN\t_\t1\tdep\t_\t_\n\n",
    "1\tx\twalk\tVERB\tVB\t_\t0\troot\t_\t_\n",
    "2\tx\tfish\tNOUN\t_\t_\t1\tdep\t_\t_\n",
    "3\tx\tcat\t_\tNN\t_\t1\tdep\t_\t_\n",
    "4\tx\tthe\tDET\tDT\t_\t1\tdep\t_\t_\n\n",
    "# newdoc id = d1\n",
    "1\tx\tbird\tNOUN\tNN\t_\t0\troot\t_\t_\n",
    "2\tx\tdog\tNOUN\tNN\t_\t1\tdep\t_\t_\n",
    "3\tx\t_\t_\t_\t_\t1\tdep\t_\t_\n",
    "4\tx\trun\tVERB\tVB\t_\t1\tdep\t_\t_\n\n",
    "1\tx\tdog\tNOUN\tNN\t_\t0\troot\t_\t_\n",
    "2\tx\tdog\tNOUN\tNN\t_\t1\tdep\t_\t_\n\n",
    "# newdoc id = d2\n",
    "1\tx\tdog\tNOUN\tNN\t_\t0\troot\t_\t_\n",
    "2\tx\tcat\tNOUN\tNN\t_\t1\tdep\t_\t_\n\n",
    "# newdoc id = d3\n",
    "1\tx\tcat\tNOUN\tNN\t_\t0\troot\t_\t_\n",
    "2\tx\tcat\tNOUN\tNN\t_\t1\tdep\t_\t_\n",
);

fn build_classed_corpus(root: &Path) -> (std::path::PathBuf, Value) {
    let input = root.join("classed.conllu");
    let artifact = root.join("classed.lingcorpus");
    fs::write(&input, CLASSED_CONLLU).expect("write CoNLL-U fixture");
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(&input)
            .output()
            .expect("run corpus build"),
    );
    let manifest: Value = serde_json::from_slice(
        &fs::read(artifact.join("manifest.json")).expect("read artifact manifest"),
    )
    .expect("parse artifact manifest");
    (artifact, manifest["analysis_identity"].clone())
}

#[test]
fn class_labels_replace_keyed_tokens_after_lexical_values() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (artifact, identity) = build_classed_corpus(root);
    let mapping = root.join("units.jsonl");
    fs::write(
        &mapping,
        format!(
            "{}\n0\n1\n0\n2\n",
            json!({"analysis_identity": identity, "unit_count": 3})
        ),
    )
    .unwrap();
    let include = root.join("include.jsonl");
    fs::write(&include, "0\n1\n").unwrap();
    let exclusions = root.join("exclusions.json");
    fs::write(
        &exclusions,
        json!({"analysis_identity": identity, "sentence_ordinals": [3]}).to_string(),
    )
    .unwrap();
    let lexical = root.join("lexical.jsonl");
    fs::write(&lexical, "\"the\"\n").unwrap();
    // "walk" is labelled with a value that XPOS also carries, and "a" with the
    // listed lexical value; "the" has a label that lexical precedence hides.
    let classes = [
        (("cat", "NOUN"), "ANIMAL"),
        (("dog", "NOUN"), "ANIMAL"),
        (("fish", "NOUN"), "ANIMAL"),
        (("run", "VERB"), "MOTION"),
        (("walk", "VERB"), "NN"),
        (("a", "DET"), "the"),
        (("the", "DET"), "IGNORED"),
    ];
    let labels = root.join("classes.jsonl");
    fs::write(
        &labels,
        classes
            .iter()
            .map(|((lemma, upos), label)| format!("{}\n", json!([[lemma, upos], label])))
            .collect::<String>(),
    )
    .unwrap();
    let classes = BTreeMap::from(classes);
    // Admitted sentences only: ordinal 3 is excluded and document 3 maps to
    // unit 2, which --include-units leaves out.
    type Token = (
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
    );
    let sentences: [(u32, &[Token]); 4] = [
        (
            0,
            &[
                (Some("the"), Some("DET"), Some("DT")),
                (Some("cat"), Some("NOUN"), Some("NN")),
                (Some("run"), Some("VERB"), Some("VB")),
                (Some("run"), Some("NOUN"), Some("NN")),
                (Some("a"), Some("DET"), Some("DT")),
                (Some("dog"), Some("NOUN"), Some("NN")),
            ],
        ),
        (
            0,
            &[
                (Some("walk"), Some("VERB"), Some("VB")),
                (Some("fish"), Some("NOUN"), None),
                (Some("cat"), None, Some("NN")),
                (Some("the"), Some("DET"), Some("DT")),
            ],
        ),
        (
            1,
            &[
                (Some("bird"), Some("NOUN"), Some("NN")),
                (Some("dog"), Some("NOUN"), Some("NN")),
                (None, None, None),
                (Some("run"), Some("VERB"), Some("VB")),
            ],
        ),
        (
            0,
            &[
                (Some("dog"), Some("NOUN"), Some("NN")),
                (Some("cat"), Some("NOUN"), Some("NN")),
            ],
        ),
    ];
    // Origins: 0 attribute, 1 lexical, 2 class.
    let project = |&(lemma, upos, xpos): &Token| {
        if lemma == Some("the") {
            return Some(("the", 1));
        }
        if let (Some(lemma), Some(upos)) = (lemma, upos)
            && let Some(label) = classes.get(&(lemma, upos))
        {
            return Some((*label, 2));
        }
        xpos.map(|value| (value, 0))
    };
    let classified = sentences
        .iter()
        .flat_map(|(_, tokens)| tokens.iter())
        .filter(|token| project(token).is_some_and(|(_, origin)| origin == 2))
        .count();

    for gap in [0usize, 1] {
        let run = |bundle: &Path, list: Option<&Path>| {
            let mut command = lingrep_without_dictionary();
            command
                .args(["--json", "mine", "--corpus"])
                .arg(&artifact)
                .args(["--attribute", "xpos", "--max-width", "3", "--max-gap"])
                .arg(gap.to_string())
                .args(["--lexical-attribute", "lemma", "--lexical-values"])
                .arg(&lexical)
                .args([
                    "--class-key",
                    "lemma",
                    "--class-key",
                    "upos",
                    "--class-labels",
                ])
                .arg(&labels)
                .arg("--unit-map")
                .arg(&mapping)
                .arg("--include-units")
                .arg(&include)
                .arg("--exclude-sentences")
                .arg(&exclusions)
                .arg("--output")
                .arg(bundle);
            if let Some(list) = list {
                command.arg("--sequences").arg(list);
            } else {
                command.arg("--bitmaps");
            }
            command.output().unwrap()
        };
        let mut expected = BTreeMap::<(String, u64, u64), BTreeMap<u32, u64>>::new();
        for (unit, tokens) in &sentences {
            let symbols = tokens.iter().map(project).collect::<Vec<_>>();
            for subset in 1usize..1 << symbols.len() {
                let positions = (0..symbols.len())
                    .filter(|index| subset & (1 << index) != 0)
                    .collect::<Vec<_>>();
                if positions.len() > 3
                    || positions.windows(2).any(|pair| pair[1] - pair[0] > gap + 1)
                {
                    continue;
                }
                let Some(window) = positions
                    .iter()
                    .map(|&index| symbols[index])
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                let mask = |wanted| {
                    window
                        .iter()
                        .enumerate()
                        .filter(|(_, (_, origin))| *origin == wanted)
                        .fold(0, |mask, (position, _)| mask | 1 << position)
                };
                let values =
                    json!(window.iter().map(|(value, _)| value).collect::<Vec<_>>()).to_string();
                *expected
                    .entry((values, mask(1), mask(2)))
                    .or_default()
                    .entry(*unit)
                    .or_default() += 1;
            }
        }
        let bundle = root.join(format!("classed-{gap}"));
        let result = run(&bundle, None);
        assert_success(&result);
        let manifest = &parse_jsonl(&result.stdout)[0]["data"];
        assert_eq!(
            manifest["value_encoding"],
            "utf8_string_array_with_lexical_and_class_masks"
        );
        assert_eq!(
            manifest["class_projection"]["keys"],
            json!(["lemma", "upos"])
        );
        assert_eq!(manifest["class_projection"]["labels"]["count"], 7);
        assert_eq!(
            manifest["class_projection"]["labels"]["digest"],
            blake3::hash(&fs::read(&labels).unwrap()).to_hex().as_str()
        );
        assert_eq!(manifest["classified_tokens"], classified);
        let list = bundle.join("patterns.jsonl");
        let rows = parse_jsonl(&fs::read(&list).unwrap());
        let bitmaps = fs::read(bundle.join("support.roaring")).unwrap();
        for (values, lexical_mask, class_mask) in [
            (json!(["NN"]), 0, 0),
            (json!(["NN"]), 0, 1),
            (json!(["the"]), 1, 0),
            (json!(["the"]), 0, 1),
        ] {
            assert!(
                rows.iter().any(|row| row["values"] == values
                    && row["lexical_mask"] == lexical_mask
                    && row["class_mask"] == class_mask),
                "{values} {lexical_mask} {class_mask}"
            );
        }
        let mut per_unit = Vec::new();
        for (id, row) in rows.iter().enumerate() {
            let key = (
                row["values"].to_string(),
                row["lexical_mask"].as_u64().unwrap(),
                row["class_mask"].as_u64().unwrap(),
            );
            let units = expected.remove(&key).unwrap_or_else(|| panic!("{row}"));
            assert_eq!(row["occurrences"], json!(units.values().sum::<u64>()));
            assert_eq!(row["support"], json!(units.len()));
            let start = row["bitmap"]["offset"].as_u64().unwrap() as usize;
            let end = start + row["bitmap"]["bytes"].as_u64().unwrap() as usize;
            let bitmap = roaring::RoaringBitmap::deserialize_from(&bitmaps[start..end]).unwrap();
            assert_eq!(
                bitmap.iter().collect::<Vec<_>>(),
                units.keys().copied().collect::<Vec<_>>()
            );
            per_unit.extend(
                units
                    .into_iter()
                    .map(|(unit, count)| json!({"sequence_id": id, "unit": unit, "count": count})),
            );
        }
        assert!(expected.is_empty(), "{expected:?}");
        let counted = root.join(format!("counted-classed-{gap}"));
        let result = run(&counted, Some(&list));
        assert_success(&result);
        assert_eq!(
            parse_jsonl(&fs::read(counted.join("unit_counts.jsonl")).unwrap()),
            per_unit
        );
    }
}

#[test]
fn class_sequences_sum_the_attribute_sequences_they_label() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (artifact, _) = build_classed_corpus(root);
    let labels = root.join("classes.jsonl");
    let classes = BTreeMap::from([("cat", "ANIMAL"), ("dog", "ANIMAL"), ("run", "MOTION")]);
    fs::write(
        &labels,
        classes
            .iter()
            .map(|(lemma, label)| format!("{}\n", json!([lemma, label])))
            .collect::<String>(),
    )
    .unwrap();
    for gap in ["0", "1"] {
        let run = |name: &str, classed: bool| {
            let bundle = root.join(format!("{name}-{gap}"));
            let mut command = lingrep_without_dictionary();
            command
                .args(["--json", "mine", "--corpus"])
                .arg(&artifact)
                .args(["--attribute", "lemma", "--max-width", "3", "--max-gap", gap]);
            if classed {
                command
                    .args(["--class-key", "lemma", "--class-labels"])
                    .arg(&labels);
            }
            assert_success(&command.arg("--output").arg(&bundle).output().unwrap());
            parse_jsonl(&fs::read(bundle.join("patterns.jsonl")).unwrap())
        };
        let mut expected = BTreeMap::<(String, u64), u64>::new();
        for row in run("plain", false) {
            let mut mask = 0;
            let values = row["values"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(position, value)| {
                    let value = value.as_str().unwrap();
                    classes.get(value).map_or(value, |label| {
                        mask |= 1 << position;
                        label
                    })
                })
                .collect::<Vec<_>>();
            *expected
                .entry((json!(values).to_string(), mask))
                .or_default() += row["occurrences"].as_u64().unwrap();
        }
        let actual = run("classed", true)
            .into_iter()
            .map(|row| {
                assert!(row.get("lexical_mask").is_none());
                (
                    (
                        row["values"].to_string(),
                        row["class_mask"].as_u64().unwrap(),
                    ),
                    row["occurrences"].as_u64().unwrap(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(actual, expected);
    }
}

#[test]
fn invalid_class_labels_and_masks_are_rejected_before_publishing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (artifact, _) = build_classed_corpus(root);
    let pair = "[[\"cat\",\"NOUN\"],\"A\"]\n";
    let cases: [(&str, &str, Option<&str>, &str); 5] = [
        (
            "duplicate",
            "[[\"cat\",\"NOUN\"],\"A\"]\n[[\"cat\",\"NOUN\"],\"B\"]\n",
            None,
            "duplicate class key",
        ),
        ("arity", "[\"cat\",\"A\"]\n", None, "class key"),
        (
            "overlap",
            pair,
            Some("{\"values\":[\"A\"],\"lexical_mask\":1,\"class_mask\":1}\n"),
            "class_mask",
        ),
        (
            "missing-mask",
            pair,
            Some("{\"values\":[\"NN\"],\"lexical_mask\":0}\n"),
            "class_mask",
        ),
        ("subtrees", pair, None, "--class-labels"),
    ];
    let lexical = root.join("lexical.jsonl");
    fs::write(&lexical, "\"the\"\n").unwrap();
    for (name, rows, sequences, message) in cases {
        let labels = root.join(format!("{name}.jsonl"));
        fs::write(&labels, rows).unwrap();
        let bundle = root.join(name);
        let mut command = lingrep_without_dictionary();
        command
            .args(["--json", "mine", "--corpus"])
            .arg(&artifact)
            .args(["--attribute", "xpos"])
            .args([
                "--class-key",
                "lemma",
                "--class-key",
                "upos",
                "--class-labels",
            ])
            .arg(&labels)
            .arg("--output")
            .arg(&bundle);
        if name == "subtrees" {
            command.arg("--dependency-subtrees");
        } else {
            command
                .args(["--lexical-attribute", "lemma", "--lexical-values"])
                .arg(&lexical);
        }
        if let Some(sequences) = sequences {
            let list = root.join(format!("{name}-sequences.jsonl"));
            fs::write(&list, sequences).unwrap();
            command.arg("--sequences").arg(list);
        }
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{name}: {stderr}");
        assert!(stderr.contains(message), "{name}: {stderr}");
        assert!(!bundle.exists(), "{name}");
    }
}

#[test]
fn wide_sequences_count_exactly_and_list_caps_are_optional() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let input = root.join("input.conllu");
    let artifact = root.join("input.lingcorpus");
    let mut sentence = String::new();
    for index in 1..=260 {
        let (head, relation) = if index == 1 { (0, "root") } else { (1, "dep") };
        sentence.push_str(&format!(
            "{index}\tx\tx\tNOUN\t_\t_\t{head}\t{relation}\t_\t_\n"
        ));
    }
    fs::write(&input, sentence).unwrap();
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(&input)
            .output()
            .unwrap(),
    );

    let mine = |name: &str, width: &str| {
        let mut command = lingrep_without_dictionary();
        command
            .args(["--json", "mine", "--corpus"])
            .arg(&artifact)
            .args(["--attribute", "upos", "--max-width", width, "--output"])
            .arg(root.join(name));
        command
    };
    let selection = root.join("long.jsonl");
    fs::write(&selection, json!({"values": vec!["NOUN"; 255]}).to_string()).unwrap();
    assert_success(
        &mine("long", "255")
            .arg("--sequences")
            .arg(&selection)
            .output()
            .unwrap(),
    );
    assert_eq!(
        parse_jsonl(&fs::read(root.join("long/unit_counts.jsonl")).unwrap()),
        vec![json!({"sequence_id": 0, "unit": 0, "count": 6})]
    );
    let limited = mine("limited", "255")
        .arg("--sequences")
        .arg(&selection)
        .args(["--max-sequence-list-bytes", "128"])
        .output()
        .unwrap();
    assert!(!limited.status.success());
    assert!(!root.join("limited").exists());
    assert!(String::from_utf8_lossy(&limited.stderr).contains("list exceeds 128 bytes"));

    fs::write(
        &selection,
        json!({"values": vec!["NOUN"; 9], "max_gap": 1}).to_string(),
    )
    .unwrap();
    assert_success(
        &mine("gapped", "9")
            .args(["--max-gap", "1", "--sequences"])
            .arg(&selection)
            .output()
            .unwrap(),
    );
    assert_eq!(
        parse_jsonl(&fs::read(root.join("gapped/unit_counts.jsonl")).unwrap()),
        vec![json!({"sequence_id": 0, "unit": 0, "count": 63_488})]
    );

    let lexical = root.join("lexical.jsonl");
    fs::write(&lexical, "\"x\"\n").unwrap();
    assert_success(
        &mine("mixed", "53")
            .args(["--lexical-attribute", "lemma", "--lexical-values"])
            .arg(&lexical)
            .output()
            .unwrap(),
    );
    let patterns = root.join("mixed/patterns.jsonl");
    let rows = parse_jsonl(&fs::read(&patterns).unwrap());
    assert_eq!(rows.len(), 53);
    assert_eq!(rows[52]["values"], json!(vec!["x"; 53]));
    assert_eq!(rows[52]["lexical_mask"], (1u64 << 53) - 1);
    assert_success(
        &mine("mixed-fixed", "53")
            .args(["--lexical-attribute", "lemma", "--lexical-values"])
            .arg(&lexical)
            .arg("--sequences")
            .arg(&patterns)
            .output()
            .unwrap(),
    );
    let counts = parse_jsonl(&fs::read(root.join("mixed-fixed/unit_counts.jsonl")).unwrap());
    assert_eq!(counts.len(), 53);
    assert_eq!(
        counts[52],
        json!({"sequence_id": 52, "unit": 0, "count": 208})
    );
}

fn check_mined_significance(root: &Path, bundle: &Path) {
    let labels = root.join("labels.jsonl");
    let manifest =
        parse_jsonl(&fs::read(bundle.join("manifest.json")).expect("read mining manifest"))
            .remove(0);
    let mut lines = vec![json!({"selection_identity":manifest["data"]["selection_identity"]})];
    lines.extend((0..3).map(
        |unit| json!({"unit":unit,"label":if unit == 0 {"one"} else {"two"},"stratum":"all"}),
    ));
    fs::write(
        &labels,
        lines
            .into_iter()
            .map(|row| row.to_string() + "\n")
            .collect::<String>(),
    )
    .expect("write significance labels");
    assert_success(
        &lingrep_without_dictionary()
            .args(["mine-significance", "--bundle"])
            .arg(bundle)
            .arg("--unit-labels")
            .arg(labels)
            .args(["--permutations", "9", "--output"])
            .arg(root.join("significance"))
            .output()
            .expect("run mine-significance"),
    );
}

#[test]
fn dependency_subtrees_match_connected_subsets_and_authored_graph_patterns() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input.conllu");
    let artifact = temp.path().join("input.lingcorpus");
    write_trees(&input);
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(&input)
            .output()
            .unwrap(),
    );
    let discover = |dest: &Path, list: Option<&Path>| {
        let mut command = lingrep_without_dictionary();
        command
            .args(["--json", "mine", "--corpus"])
            .arg(&artifact)
            .args([
                "--attribute",
                "upos",
                "--attribute",
                "lemma",
                "--dependency-subtrees",
                "--max-width",
                "4",
                "--output",
            ])
            .arg(dest);
        if let Some(list) = list {
            command.arg("--sequences").arg(list);
        } else {
            command.arg("--bitmaps");
        }
        command.output().unwrap()
    };
    let bundle = temp.path().join("discovered");
    let mined = discover(&bundle, None);
    assert_success(&mined);
    let rows_bytes = fs::read(bundle.join("patterns.jsonl")).unwrap();
    let rows = parse_jsonl(&rows_bytes);
    let mut expected = BTreeMap::<String, BTreeMap<u32, u64>>::new();
    let sentences: &[(u32, &[Option<&str>])] = &[
        (0, &[Some("a"), Some("a"), Some("a"), None, Some("b")]),
        (0, &[Some("ignored")]),
        (1, &[Some("a"), Some("b")]),
        (2, &[None]),
    ];
    for &(unit, words) in sentences {
        for subset in 1usize..1 << words.len() {
            let nodes = (0..words.len())
                .filter(|index| subset & (1 << index) != 0)
                .collect::<Vec<_>>();
            if nodes.len() > 4
                || nodes.iter().any(|&index| words[index].is_none())
                || nodes.len() > 1 && nodes[0] != 0
            {
                continue;
            }
            let label = words[nodes[0]].unwrap();
            let mut child_labels = nodes[1..]
                .iter()
                .map(|&index| words[index].unwrap())
                .collect::<Vec<_>>();
            child_labels.sort_unstable();
            let children = child_labels.into_iter().map(|word| {
                json!({"relation":"dep", "node":{"values":["NOUN",word], "children":[]}})
            }).collect::<Vec<_>>();
            let key = json!({"values":["NOUN", label], "children":children}).to_string();
            *expected.entry(key).or_default().entry(unit).or_default() += 1;
        }
    }
    let bitmaps = fs::read(bundle.join("support.roaring")).unwrap();
    let mut selected_counts = Vec::new();
    assert_eq!(rows.len(), expected.len());
    for (id, row) in rows.iter().enumerate() {
        let units = expected.remove(&row["tree"].to_string()).unwrap();
        assert_eq!(row["occurrences"], json!(units.values().sum::<u64>()));
        assert_eq!(row["support"], json!(units.len()));
        let offset = row["bitmap"]["offset"].as_u64().unwrap() as usize;
        let bytes = row["bitmap"]["bytes"].as_u64().unwrap() as usize;
        let bitmap =
            roaring::RoaringBitmap::deserialize_from(&bitmaps[offset..offset + bytes]).unwrap();
        assert_eq!(
            bitmap.into_iter().collect::<Vec<_>>(),
            units.keys().copied().collect::<Vec<_>>()
        );
        selected_counts.extend(
            units
                .into_iter()
                .map(|(unit, count)| json!({"sequence_id":id, "unit":unit, "count":count})),
        );
    }

    let list = temp.path().join("trees.jsonl");
    fs::write(&list, rows_bytes).unwrap();
    let counted = temp.path().join("counted");
    assert_success(&discover(&counted, Some(&list)));
    assert_eq!(
        parse_jsonl(&fs::read(counted.join("unit_counts.jsonl")).unwrap()),
        selected_counts
    );

    let authored = lingrep_without_dictionary()
        .args(["--json", "matches", "--pattern",
            "pattern pair := (?<h> [upos=NOUN & lemma=a]) where $h -[dep]-> (?<a> [lemma=a]), $h -[dep]-> (?<b> [lemma=a]), $a < $b.",
            "--corpus"])
        .arg(&artifact)
        .args(["--limit", "all"]).output().unwrap();
    assert_success(&authored);
    let authored_count = parse_jsonl(&authored.stdout)
        .into_iter()
        .filter(|row| row["type"] == "match")
        .count();
    let child = || json!({"relation":"dep","node":{"values":["NOUN","a"],"children":[]}});
    let pair = json!({"values":["NOUN","a"],"children":[child(), child()]});
    let mined_pair = rows.iter().find(|row| row["tree"] == pair).unwrap();
    assert_eq!(mined_pair["occurrences"], json!(authored_count));
    assert_eq!(authored_count, 1);

    check_mined_significance(temp.path(), &bundle);
}

#[test]
fn fixed_mining_uses_summary_windows_and_preserves_document_counts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (artifact, identity) = build_classed_corpus(root);
    let exclusions = root.join("exclusions.json");
    fs::write(
        &exclusions,
        json!({"analysis_identity": identity, "sentence_ordinals": [0, 2]}).to_string(),
    )
    .unwrap();
    let patterns = root.join("patterns.lx");
    fs::write(&patterns, "dogs := [lemma=dog] [lemma=dog].\n").unwrap();
    let sequences = root.join("sequences.jsonl");
    fs::write(&sequences, "{\"values\":[\"dog\",\"dog\"]}\n").unwrap();

    for (basis, second_window) in [("admitted-tokens", 0), ("all-tokens", 2)] {
        let summarize = lingrep_without_dictionary()
            .args(["--json", "summarize", "--corpus"])
            .arg(&artifact)
            .args(["--patterns"])
            .arg(&patterns)
            .args(["--exclude-sentences"])
            .arg(&exclusions)
            .args(["--by-window", "2", "--window-position-basis", basis])
            .output()
            .unwrap();
        assert_success(&summarize);
        let windows = parse_jsonl(&summarize.stdout)
            .into_iter()
            .filter(|row| row["type"] == "window")
            .map(|row| row["data"].clone())
            .collect::<Vec<_>>();

        let run = |bundle: &Path, flags: &[&str]| {
            assert_success(
                &lingrep_without_dictionary()
                    .args(["--json", "mine", "--corpus"])
                    .arg(&artifact)
                    .args(["--attribute", "lemma", "--sequences"])
                    .arg(&sequences)
                    .arg("--exclude-sentences")
                    .arg(&exclusions)
                    .args(flags)
                    .arg("--output")
                    .arg(bundle)
                    .output()
                    .unwrap(),
            );
        };
        let by_document = root.join(format!("docs-{basis}"));
        let by_window = root.join(format!("windows-{basis}"));
        run(&by_document, &[]);
        run(
            &by_window,
            &["--by-window", "2", "--window-position-basis", basis],
        );

        let rows = |bundle: &Path, file| parse_jsonl(&fs::read(bundle.join(file)).unwrap());
        let totals = rows(&by_window, "windows.jsonl");
        assert_eq!(totals.len(), windows.len());
        for (mining, summary) in totals.iter().zip(&windows) {
            for field in ["document_ordinal", "window_ordinal", "tokens", "sentences"] {
                assert_eq!(mining[field], summary[field], "{basis}: {field}");
            }
        }
        let counts = rows(&by_window, "window_counts.jsonl");
        assert_eq!(
            counts,
            [
                json!({"sequence_id":0, "document_ordinal":1, "window_ordinal":second_window, "count":1})
            ],
        );
        assert_eq!(
            rows(&by_document, "unit_counts.jsonl"),
            [json!({"sequence_id":0, "unit":1, "count":1})],
        );
        assert_eq!(
            windows
                .iter()
                .filter(|row| row["counts"]["dogs"] == 1)
                .map(|row| (&row["document_ordinal"], &row["window_ordinal"]))
                .collect::<Vec<_>>(),
            [(&counts[0]["document_ordinal"], &counts[0]["window_ordinal"])],
        );
    }
}
