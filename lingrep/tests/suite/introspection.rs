// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::unwrap_used)]

use std::io::{Read, Seek, SeekFrom, Write};

use crate::support::{dict_path, lingrep_without_dictionary, parse_jsonl};

#[test]
fn discover_names_annotations_and_question_documents() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("sample.conllu");
    let artifact = directory.path().join("sample.lingcorpus");
    std::fs::write(
        &source,
        concat!(
            "# sent_id = first\n",
            "# lingrep_spans = [{\"kind\":\"knp.base_phrase\",\"start\":0,\"end\":1,\"head\":0}]\n",
            "# lingrep_relations = {\"version\":1,\"observed\":[\"pas\"],\"edges\":[]}\n",
            "1\tAlice\tAlice\tNOUN\t_\t_\t0\troot\t_\t_\n\n",
            "# sent_id = second\n",
            r#"# lingrep_spans = [{"kind":"knp.base_phrase","start":0,"end":1,"head":0}]"#,
            "\n",
            r#"# lingrep_relations = {"version":1,"edges":[{"layer":"coreference","label":"=","source_span":0,"target":{"kind":"span","sentence":"first","span":0}}],"entities":[{"entity":1,"span":0,"membership":"identity"}]}"#,
            "\n1\tBeans\tbean\tNOUN\t_\t_\t0\troot\t_\t_\n\n",
        ),
    )
    .unwrap();
    let ling = || {
        let mut cmd = lingrep_without_dictionary();
        cmd.env("LINGREP_CORPUS_HOME", directory.path().join("names"));
        cmd
    };
    ling()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&source)
        .assert()
        .success();
    ling()
        .args(["corpus", "name", "sample"])
        .arg(&artifact)
        .assert()
        .success();
    let names = ling().args(["--json", "corpus", "list"]).assert().success();
    let names = parse_jsonl(&names.get_output().stdout);
    assert_eq!(names[0]["data"]["name"], "sample");
    assert_eq!(names[0]["data"]["available"], true);
    let inspected = ling()
        .args(["--json", "corpus", "inspect", "sample", "--annotations"])
        .assert()
        .success();
    let events = parse_jsonl(&inspected.get_output().stdout);
    let annotations = &events.last().unwrap()["data"]["annotations"];
    assert_eq!(annotations["span_kinds"]["knp.base_phrase"], 2);
    assert_eq!(
        annotations["relation_layers"]["pas"]["observed_sentences"],
        1
    );
    assert_eq!(annotations["relation_layers"]["pas"]["edges"], 0);
    assert_eq!(
        annotations["relation_layers"]["coreference"],
        serde_json::json!({"observed_sentences": 1, "edges": 1})
    );
    assert!(annotations["relation_layers"].get("discourse").is_none());
    assert_eq!(annotations["entity_memberships"], 1);

    let query = |key: &str| {
        let result = ling()
            .args([
                "--json",
                "matches",
                "--pattern",
                "noun := [upos=NOUN].",
                "--corpus",
                "sample",
                "--where",
            ])
            .arg(format!("@sentence.{key} = first"))
            .assert()
            .success();
        parse_jsonl(&result.get_output().stderr)
    };
    assert!(query("sent_id").is_empty());
    let warnings = query("snet_id");
    assert_eq!(warnings[0]["data"]["code"], "scope_field_unavailable");

    let starter = ling()
        .args(["question", "init", "--pattern", "noun := [upos=NOUN]."])
        .assert()
        .success();
    let schema = lingrep::protocol::registry::get(lingrep::protocol::ContractId::Question)
        .to_detail()
        .unwrap()
        .json_schema
        .unwrap();
    let starter_value: serde_json::Value =
        serde_json::from_slice(&starter.get_output().stdout).unwrap();
    assert!(
        jsonschema::validator_for(&schema)
            .unwrap()
            .is_valid(&starter_value)
    );
    let question = directory.path().join("starter.json");
    std::fs::write(&question, &starter.get_output().stdout).unwrap();
    let answer = ling()
        .args(["question", "run"])
        .arg(question)
        .args(["--corpus", "sample"])
        .assert()
        .success();
    assert!(String::from_utf8_lossy(&answer.get_output().stdout).contains("Alice"));

    std::fs::remove_file(source).unwrap();
    ling()
        .args(["corpus", "inspect", "sample"])
        .assert()
        .success();
    std::fs::remove_dir_all(artifact).unwrap();
    let listed = ling().args(["--json", "corpus", "list"]).assert().success();
    let missing = parse_jsonl(&listed.get_output().stdout);
    assert_eq!(missing[0]["data"]["name"], "sample");
    assert_eq!(missing[0]["data"]["available"], false);
    assert!(missing[0]["data"]["problem"].is_string());
}

#[test]
fn annotation_inventory_pages_large_span_vocabularies_in_kind_order() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("sample.conllu");
    let artifact = directory.path().join("sample.lingcorpus");
    let spans = (0..=256)
        .rev()
        .map(|index| serde_json::json!({"kind": format!("custom.kind_{index:03}"), "start": 0, "end": 1}))
        .collect::<Vec<_>>();
    let sentence = |spans: &[serde_json::Value]| {
        format!(
            "# lingrep_spans = {}\n1\tA\ta\tNOUN\t_\t_\t0\troot\t_\t_\n\n",
            serde_json::to_string(spans).unwrap()
        )
    };
    std::fs::write(&source, sentence(&spans) + &sentence(&spans[..1])).unwrap();
    lingrep_without_dictionary()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&source)
        .assert()
        .success();
    let inspect = |after: Option<&str>| {
        let mut command = lingrep_without_dictionary();
        command
            .args(["--json", "corpus", "inspect", "--annotations"])
            .arg(&artifact);
        if let Some(after) = after {
            command.args(["--after-span-kind", after]);
        }
        let output = command.assert().success();
        parse_jsonl(&output.get_output().stdout).last().unwrap()["data"]["annotations"].clone()
    };
    let first = inspect(None);
    assert_eq!(first["span_kinds"].as_object().unwrap().len(), 256);
    assert_eq!(first["span_kinds"]["custom.kind_255"], 1);
    assert_eq!(first["unlisted_spans"], 2);
    let next = inspect(Some("custom.kind_255"));
    assert_eq!(
        next["span_kinds"],
        serde_json::json!({"custom.kind_256": 2})
    );
    assert_eq!(next["unlisted_spans"], 0);
}

#[test]
fn stanza_package_inventory_uses_the_selected_metadata() {
    let directory = tempfile::tempdir().unwrap();
    let resources = directory.path().join("resources.json");
    std::fs::write(
        &resources,
        r#"{
          "fr": {
            "lang_name": "French",
            "tokenize": {"gsd_nocharlm": {}, "combined": {}},
            "mwt": {"gsd": {}},
            "ner": {"wikiner": {}},
            "default_processors": {"tokenize": "gsd_nocharlm", "mwt": "gsd", "ner": "wikiner"}
          },
          "fr-ca": {"alias": "fr"},
          "url": "https://example.com/models"
        }"#,
    )
    .unwrap();
    let inventory = |language: Option<&str>| {
        let mut cmd = lingrep_without_dictionary();
        cmd.args(["--json", "analyzer", "packages", "stanza", "--resources"])
            .arg(&resources);
        if let Some(language) = language {
            cmd.args(["--language", language]);
        }
        cmd
    };
    let listed = inventory(None).assert().success();
    let languages = parse_jsonl(&listed.get_output().stdout);
    assert_eq!(languages.len(), 2);
    assert_eq!(languages[0]["data"]["language"], "fr");
    assert_eq!(languages[1]["data"]["language"], "fr-ca");
    let french = inventory(Some("fr-ca")).assert().success();
    let details = parse_jsonl(&french.get_output().stdout);
    let french = &details[0]["data"];
    assert_eq!(french["name"], "French");
    assert_eq!(
        french["packages"]["tokenize"],
        serde_json::json!(["combined", "gsd_nocharlm"])
    );
    assert_eq!(
        french["defaults"],
        serde_json::json!({"tokenize": "gsd_nocharlm", "mwt": "gsd"})
    );
    assert!(french["packages"].get("ner").is_none());
    inventory(Some("missing")).assert().code(2);
}

#[test]
fn stanza_rejects_unsupported_processors_before_provisioning() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("bundle");
    let rejected = lingrep_without_dictionary()
        .args([
            "analyzer",
            "prepare",
            "stanza",
            "--language",
            "fr",
            "--package",
            "tokenize=gsd",
            "--package",
            "ner=wikiner",
            "--output",
        ])
        .arg(&output)
        .assert()
        .code(2);
    assert!(
        String::from_utf8_lossy(&rejected.get_output().stderr)
            .contains("analyzer packages stanza --language fr")
    );
    assert!(!output.exists());
}

#[cfg(feature = "web")]
#[test]
fn serve_capabilities_report_successful_signal_shutdown() {
    for command in ["serve", "matches"] {
        let output = lingrep_without_dictionary()
            .args(["describe", command, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let records = parse_jsonl(&output.stdout);
        let codes = records[0]["data"]["exit_codes"].as_array().unwrap();
        if command == "serve" {
            assert!(
                codes
                    .iter()
                    .any(|code| code.as_str().unwrap().starts_with("0=")
                        && code.as_str().unwrap().contains("SIGINT")
                        && code.as_str().unwrap().contains("SIGTERM"))
            );
            assert!(
                !codes
                    .iter()
                    .any(|code| code.as_str().unwrap().starts_with("130=")
                        || code.as_str().unwrap().starts_with("143="))
            );
        } else {
            assert!(codes.contains(&serde_json::json!("130=SIGINT")));
            assert!(codes.contains(&serde_json::json!("143=SIGTERM")));
        }
    }
}

#[test]
fn describe_is_derived_from_the_public_parser_surface() {
    let output = lingrep_without_dictionary()
        .args(["describe", "matches", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let record = &parse_jsonl(&output.stdout)[0];
    assert_eq!(record["schema"], "lingrep.capabilities/v1");
    assert_eq!(record["data"]["command"], "matches");
    assert_eq!(
        record["data"]["output_modes"],
        serde_json::json!(["human", "json", "tsv"])
    );
    let arguments = record["data"]["arguments"].as_array().unwrap();
    assert!(
        arguments
            .iter()
            .any(|arg| arg["name"] == "context_color_depth")
    );
    assert!(arguments.iter().any(|arg| {
        arg["name"] == "context_color_theme"
            && arg["values"] == serde_json::json!(["auto", "dark", "light"])
    }));
    let color_defaults = record["data"]["defaults"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|value| value.as_str())
        .filter(|value| value.starts_with("context_color_"))
        .collect::<Vec<_>>();
    assert_eq!(
        color_defaults,
        ["context_color_depth=5", "context_color_theme=auto"]
    );
    assert!(arguments.iter().any(|arg| arg["name"] == "align_hits"));
    assert!(
        arguments
            .iter()
            .any(|arg| arg["name"] == "morpheme_separator")
    );
    assert!(arguments.iter().any(|arg| {
        arg["name"] == "progress" && arg["values"] == serde_json::json!(["auto", "always", "never"])
    }));
}

#[test]
fn describe_publishes_typed_argv_examples_and_registry_owned_contracts() {
    let output = lingrep_without_dictionary()
        .args(["describe", "matches", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let records = parse_jsonl(&output.stdout);
    let data = &records[0]["data"];
    let example = &data["examples"][0];
    assert_eq!(example["argv"][0], "matches");
    assert_eq!(example["argv"][2], "{patterns}");
    assert!(example["placeholders"]["patterns"].is_string());
    assert!(example["placeholders"]["dictionary"].is_string());
    assert!(example["placeholders"]["root"].is_string());
    assert_eq!(
        data["schemas"],
        serde_json::json!(["lingrep.invocation/v1", "lingrep.query/v2"])
    );
    assert_eq!(
        data["tsv_contracts"],
        serde_json::json!(["lingrep.evidence-tsv/v1", "lingrep.matches-tsv/v1"])
    );
}

#[test]
fn human_describe_explains_example_purpose_and_placeholders() {
    let output = lingrep_without_dictionary()
        .args(["describe", "matches"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("example — Search a direct corpus with a lingrep patterns catalog."));
    assert!(
        stdout.contains("ling matches --patterns '{patterns}' --dict-path '{dictionary}' '{root}'")
    );
    assert!(stdout.contains("patterns: lingrep patterns catalog file"));
    assert!(stdout.contains("dictionary: Vibrato dictionary cache"));
    assert!(stdout.contains("root: direct corpus root"));
    assert!(stdout.contains("options: ling matches --help-all"));
    assert!(!stdout.contains("schemas:"));
    assert!(!stdout.contains("lingrep.matches-tsv/v1"));
}

#[test]
fn human_contract_detail_exposes_tsv_layout() {
    let output = lingrep_without_dictionary()
        .args(["contracts", "lingrep.matches-tsv/v1"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("columns: sequence, pattern, source_name, document_ordinal"));
    assert!(stdout.contains("match_start, match_end, left_surface, surface, right_surface"));
    assert!(stdout.contains("header: none"));
    assert!(stdout.contains("escaping: UTF-8, LF-terminated, RFC-4180-style quoted fields"));
}

#[test]
fn explain_reports_the_default_cache_without_traversing_the_root() {
    let temp = tempfile::tempdir().unwrap();
    let blocked = temp.path().join("must-not-be-traversed");
    std::fs::create_dir(&blocked).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o000)).unwrap();
    }

    let output = lingrep_without_dictionary()
        .args([
            "matches",
            "--plan",
            "--json",
            "--pattern",
            "[].",
            "--dict-path",
            dict_path().to_str().unwrap(),
            temp.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let record = &parse_jsonl(&output.stdout)[0];
    assert_eq!(record["schema"], "lingrep.invocation/v1");
    assert_eq!(record["data"]["input_kind"], "direct");
}

#[test]
fn doctor_probe_failure_is_runtime_failure_not_usage() {
    let data_home = tempfile::tempdir().unwrap();
    let output = lingrep_without_dictionary()
        .env_remove("LINGREP_DICTIONARY_PATH")
        .env("XDG_DATA_HOME", data_home.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let record = &parse_jsonl(&output.stdout)[0];
    assert_eq!(record["schema"], "lingrep.doctor/v1");
    assert_eq!(record["data"]["ready"], false);

    let usage = lingrep_without_dictionary()
        .args(["doctor", "unexpected"])
        .output()
        .unwrap();
    assert_eq!(usage.status.code(), Some(2));
}

#[test]
fn doctor_dictionary_evidence_matches_the_dictionary_identity() {
    let dictionary = dict_path();
    let output = lingrep_without_dictionary()
        .args(["doctor", "--json", "--dict-path"])
        .arg(&dictionary)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let record = &parse_jsonl(&output.stdout)[0];
    let probe = &record["data"]["probes"][0];
    assert_eq!(probe["kind"], "dictionary");
    let identity =
        lingrep_core::dictionary::dictionary_identity(dictionary.to_str().unwrap()).unwrap();
    assert_eq!(
        probe["evidence"]["blake3"],
        blake3::Hash::from(identity).to_hex().to_string()
    );
}

#[cfg(unix)]
#[test]
fn doctor_rejects_an_unreadable_dictionary_with_a_cached_identity() {
    use std::os::unix::fs::PermissionsExt;

    let dictionary = lingrep_core::testing::MiniDictionary::new();
    let cache = tempfile::tempdir().unwrap();
    for path in [dictionary.path(), dictionary.compressed_path()] {
        let doctor = || {
            lingrep_without_dictionary()
                .env("XDG_CACHE_HOME", cache.path())
                .args(["doctor", "--json", "--dict-path"])
                .arg(path)
                .output()
                .unwrap()
        };
        let initial = doctor();
        assert_eq!(initial.status.code(), Some(0));
        let initial = parse_jsonl(&initial.stdout);
        let permissions = std::fs::metadata(path).unwrap().permissions();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let access_error = std::fs::File::open(path).err();
        let unreadable = doctor();
        std::fs::set_permissions(path, permissions).unwrap();
        let Some(access_error) = access_error else {
            eprintln!("Skipping permission rejection: this account can read mode-000 files");
            continue;
        };
        assert_eq!(access_error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(unreadable.status.code(), Some(1));
        let unreadable = parse_jsonl(&unreadable.stdout);
        assert_eq!(unreadable[0]["data"]["ready"], false);
        assert_eq!(unreadable[0]["data"]["probes"][0]["ok"], false);
        assert_eq!(unreadable[0]["data"]["probes"][0]["code"], "dictionary");
        let restored = doctor();
        assert_eq!(restored.status.code(), Some(0));
        assert_eq!(parse_jsonl(&restored.stdout), initial);
    }
}

#[test]
fn doctor_runs_explicit_probes_in_order_after_independent_failures() {
    let temp = tempfile::tempdir().unwrap();
    let artifact = temp.path().join("artifact");
    tokio::runtime::Runtime::new().unwrap().block_on(
        crate::support::build_single_sentence_artifact(&artifact, "猫。", &[]),
    );
    let missing_dictionary = temp.path().join("missing.dic.zst");
    let output = lingrep_without_dictionary()
        .args(["doctor", "--json", "--dict-path"])
        .arg(&missing_dictionary)
        .arg("--patterns")
        .arg(crate::support::fixture("one.lx"))
        .arg("--corpus")
        .arg(&artifact)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let records = parse_jsonl(&output.stdout);
    let probes = records[0]["data"]["probes"].as_array().unwrap();
    // The binding probe is derived: the dictionary failure is independent of
    // it, and its catalog and corpus prerequisites were both admitted.
    assert_eq!(
        probes
            .iter()
            .map(|probe| probe["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["dictionary", "catalog", "corpus", "binding"]
    );
    assert_eq!(
        probes
            .iter()
            .map(|probe| probe["ok"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        [false, true, true, true]
    );
    let invalid_catalog = temp.path().join("invalid.lx");
    std::fs::write(&invalid_catalog, "p := (.").unwrap();
    let missing_corpus = temp.path().join("missing-artifact");
    for (catalog, corpus, admitted) in [
        (
            invalid_catalog.as_path(),
            artifact.as_path(),
            [false, false, true],
        ),
        (
            crate::support::fixture("one.lx").as_path(),
            missing_corpus.as_path(),
            [false, true, false],
        ),
        (
            invalid_catalog.as_path(),
            missing_corpus.as_path(),
            [false, false, false],
        ),
    ] {
        let output = lingrep_without_dictionary()
            .args(["doctor", "--json", "--dict-path"])
            .arg(&missing_dictionary)
            .arg("--patterns")
            .arg(catalog)
            .arg("--corpus")
            .arg(corpus)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let records = parse_jsonl(&output.stdout);
        let probes = records[0]["data"]["probes"].as_array().unwrap();
        assert_eq!(
            probes
                .iter()
                .map(|probe| probe["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["dictionary", "catalog", "corpus"]
        );
        assert_eq!(
            probes
                .iter()
                .map(|probe| probe["ok"].as_bool().unwrap())
                .collect::<Vec<_>>(),
            admitted
        );
    }
}

/// The binding probe reads the corpus's stored schema, so `doctor` names the
/// exact attributes a `matches` run over this pair would warn about.
#[test]
fn doctor_binding_probe_names_unavailable_attributes() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("one.conllu");
    std::fs::write(
        &input,
        "# text = 猫がいる。\n\
         1\t猫\t猫\tNOUN\t名詞\t_\t3\tnsubj\t_\t_\n\
         2\tが\tが\tADP\t助詞\t_\t1\tcase\t_\t_\n\
         3\tいる\tいる\tVERB\t動詞\t_\t0\troot\t_\t_\n\n",
    )
    .unwrap();
    let artifact = temp.path().join("one.lingcorpus");
    let built = crate::support::lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let catalog = temp.path().join("unidic.lx");
    std::fs::write(&catalog, "p := [unidic.pos1=名詞].\n").unwrap();

    let output = lingrep_without_dictionary()
        .args(["doctor", "--json", "--dict-path"])
        .arg(dict_path())
        .arg("--patterns")
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = parse_jsonl(&output.stdout);
    let probes = records[0]["data"]["probes"].as_array().unwrap();
    let binding = probes
        .iter()
        .find(|probe| probe["kind"] == "binding")
        .expect("the binding probe runs when both halves are admitted");
    assert_eq!(binding["ok"], true);
    assert_eq!(
        binding["evidence"]["unavailable"][0]["attribute"],
        "unidic.pos1"
    );
    assert_eq!(binding["evidence"]["unavailable"][0]["definitions"][0], "p");
}

#[test]
fn doctor_binding_probe_fails_on_an_unsatisfiable_where_clause() {
    let temp = tempfile::tempdir().unwrap();
    let artifact = temp.path().join("artifact");
    tokio::runtime::Runtime::new().unwrap().block_on(
        crate::support::build_single_sentence_artifact(&artifact, "猫。", &[]),
    );
    let catalog = temp.path().join("dep.lx");
    std::fs::write(
        &catalog,
        "pattern p := (?<s> [text=猫]) (?<v> [text=走る]) where $v -[nsubj]-> $s.\n",
    )
    .unwrap();

    let output = lingrep_without_dictionary()
        .args(["doctor", "--json", "--dict-path"])
        .arg(dict_path())
        .arg("--patterns")
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let records = parse_jsonl(&output.stdout);
    assert_eq!(records[0]["data"]["ready"], false);
    let probes = records[0]["data"]["probes"].as_array().unwrap();
    let binding = probes
        .iter()
        .find(|probe| probe["kind"] == "binding")
        .unwrap();
    assert_eq!(binding["ok"], false);
    assert_eq!(
        binding["evidence"]["required_missing"],
        serde_json::json!(["dep.head", "dep.rel"])
    );
}

#[test]
fn explicit_dictionary_overrides_a_broken_environment_binding() {
    let dictionary = dict_path();
    let output = crate::support::lingrep()
        .env("LINGREP_DICTIONARY_PATH", "/definitely/missing.dic.zst")
        .args(["doctor", "--json", "--dict-path"])
        .arg(&dictionary)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = parse_jsonl(&output.stdout);
    let probe = &records[0]["data"]["probes"][0];
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["target"], dictionary.display().to_string());
    assert_eq!(probe["evidence"]["type"], "dictionary");
}

#[test]
fn doctor_corpus_is_bounded_open_not_full_verification() {
    let temp = tempfile::tempdir().unwrap();
    let artifact = temp.path().join("artifact");
    tokio::runtime::Runtime::new().unwrap().block_on(
        crate::support::build_single_sentence_artifact(&artifact, "猫。", &[]),
    );
    let provenance = artifact.join("provenance.sqlite");
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&provenance)
        .unwrap();
    let offset = file.metadata().unwrap().len() / 2;
    file.seek(SeekFrom::Start(offset)).unwrap();
    let mut byte = [0_u8; 1];
    file.read_exact(&mut byte).unwrap();
    byte[0] ^= 0x01;
    file.seek(SeekFrom::Start(offset)).unwrap();
    file.write_all(&byte).unwrap();
    file.flush().unwrap();

    let doctor = crate::support::lingrep()
        .args(["doctor", "--json", "--dict-path"])
        .arg(dict_path())
        .arg("--corpus")
        .arg(&artifact)
        .output()
        .unwrap();
    assert!(
        doctor.status.success(),
        "{}",
        String::from_utf8_lossy(&doctor.stderr)
    );

    let verify = lingrep_without_dictionary()
        .args(["corpus", "inspect", "--verify", "--json"])
        .arg(&artifact)
        .output()
        .unwrap();
    assert_eq!(verify.status.code(), Some(1));
    assert_eq!(
        parse_jsonl(&verify.stderr)[0]["data"]["code"],
        "component_checksum_mismatch"
    );
}

fn conllu_artifact(directory: &std::path::Path) -> std::path::PathBuf {
    let input = directory.join("one.conllu");
    std::fs::write(
        &input,
        "1\t猫\t猫\tNOUN\t名詞\t_\t0\troot\t_\t_\n2\t。\t。\tPUNCT\t補助記号\t_\t1\tpunct\t_\t_\n\n",
    )
    .unwrap();
    let artifact = directory.join("one.lingcorpus");
    let built = lingrep_without_dictionary()
        .env_remove("LINGREP_DICTIONARY_PATH")
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    artifact
}

#[test]
fn doctor_selects_checks_from_explicit_inputs() {
    let temp = tempfile::tempdir().unwrap();
    let data_home = tempfile::tempdir().unwrap();
    let artifact = conllu_artifact(temp.path());
    let catalog = crate::support::fixture("one.lx");
    let missing_dictionary = temp.path().join("missing.dic");
    let patterns = ["--patterns", catalog.to_str().unwrap()];
    let corpus = ["--corpus", artifact.to_str().unwrap()];
    let explicit = ["--dict-path", missing_dictionary.to_str().unwrap()];

    for (inputs, kinds, oks) in [
        (vec![], vec!["dictionary"], vec![false]),
        (
            patterns.to_vec(),
            vec!["dictionary", "catalog"],
            vec![false, true],
        ),
        (corpus.to_vec(), vec!["corpus"], vec![true]),
        (
            [patterns, corpus].concat(),
            vec!["catalog", "corpus", "binding"],
            vec![true, true, true],
        ),
        (
            [explicit, corpus].concat(),
            vec!["dictionary", "corpus"],
            vec![false, true],
        ),
    ] {
        let output = lingrep_without_dictionary()
            .env_remove("LINGREP_DICTIONARY_PATH")
            .env("XDG_DATA_HOME", data_home.path())
            .args(["doctor", "--json"])
            .args(&inputs)
            .output()
            .unwrap();
        let record = &parse_jsonl(&output.stdout)[0];
        let probes = record["data"]["probes"].as_array().unwrap();
        assert_eq!(
            probes
                .iter()
                .map(|probe| probe["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            kinds,
            "{inputs:?}"
        );
        assert_eq!(
            probes
                .iter()
                .map(|probe| probe["ok"].as_bool().unwrap())
                .collect::<Vec<_>>(),
            oks,
            "{inputs:?}"
        );
        let ready = oks.iter().all(|ok| *ok);
        assert_eq!(record["data"]["ready"], ready, "{inputs:?}");
        assert_eq!(output.status.code(), Some(i32::from(!ready)), "{inputs:?}");
    }
}

#[test]
fn doctor_human_output_counts_checks_and_renders_warnings() {
    let temp = tempfile::tempdir().unwrap();
    let dictionary = lingrep_core::testing::MiniDictionary::new();
    let artifact = conllu_artifact(temp.path());
    let catalog = temp.path().join("warned.lx");
    std::fs::write(
        &catalog,
        "p := [unidic.pos1=名詞].\nfragment f := [upos=NOUN].\n",
    )
    .unwrap();
    let run = |json: bool| {
        let mut command = lingrep_without_dictionary();
        command.arg("doctor");
        if json {
            command.arg("--json");
        }
        command
            .arg("--dict-path")
            .arg(dictionary.path())
            .arg("--patterns")
            .arg(&catalog)
            .arg("--corpus")
            .arg(&artifact)
            .output()
            .unwrap()
    };

    let human = run(false);
    assert_eq!(human.status.code(), Some(0));
    let catalog = catalog.display();
    let artifact = artifact.display();
    assert_eq!(
        String::from_utf8(human.stdout).unwrap(),
        format!(
            "ling doctor: 4 checks passed\n  \
             ok dictionary [{}]: dictionary readable; identity available\n  \
             warning catalog [{catalog}]: catalog compiled with 1 warning; run `ling check` for details\n  \
             ok corpus [{artifact}]: artifact admitted without full content verification\n  \
             warning binding [{catalog} against {artifact}]: never supplied by this token schema: `unidic.pos1` (referenced by p)\n",
            dictionary.path().display()
        )
    );

    let json = run(true);
    assert_eq!(json.status.code(), Some(0));
    assert_eq!(parse_jsonl(&json.stdout)[0]["data"]["ready"], true);
}

#[test]
fn doctor_human_output_counts_failed_checks() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing.dic");
    let output = lingrep_without_dictionary()
        .args(["doctor", "--dict-path"])
        .arg(&missing)
        .arg("--patterns")
        .arg(crate::support::fixture("one.lx"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let mut lines = stdout.lines();
    assert_eq!(lines.next(), Some("ling doctor: 1 of 2 checks failed"));
    let failure = lines.next().unwrap();
    assert!(failure.starts_with("  FAIL dictionary ["), "{failure}");
    assert_eq!(failure.matches("Dictionary error:").count(), 1, "{failure}");
}

#[test]
fn doctor_reports_a_dictionary_resource_mismatch_as_a_warning() {
    let temp = tempfile::tempdir().unwrap();
    let dictionary = lingrep_core::testing::MiniDictionary::new();
    let catalog = temp.path().join("csj.lx");
    std::fs::write(
        &catalog,
        "analyzer: { family: \"vibrato\", resource: \"unidic-csj\" }\np := [text=猫].\n",
    )
    .unwrap();
    for (explicit, json) in [(true, false), (false, false), (true, true)] {
        let mut command = lingrep_without_dictionary();
        command.arg("doctor");
        if json {
            command.arg("--json");
        }
        if explicit {
            command.arg("--dict-path").arg(dictionary.path());
        } else {
            command.env("LINGREP_DICTIONARY_PATH", dictionary.path());
        }
        let output = command.arg("--patterns").arg(&catalog).output().unwrap();
        let label = format!("explicit={explicit} json={json}");
        assert_eq!(output.status.code(), Some(0), "{label}");
        if json {
            let diagnostics = parse_jsonl(&output.stderr);
            assert_eq!(diagnostics.len(), 1, "{label}");
            assert_eq!(
                diagnostics[0]["data"]["code"],
                "dictionary_binding_mismatch"
            );
            assert_eq!(diagnostics[0]["data"]["severity"], "warning");
            let records = parse_jsonl(&output.stdout);
            assert_eq!(records.len(), 1);
            assert_eq!(records[0]["data"]["ready"], true);
        } else {
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(
                stderr.starts_with("warning[dictionary_binding_mismatch]: ")
                    && stderr.contains("`mini`"),
                "{label}: {stderr}"
            );
        }
    }
}

#[test]
fn plans_validate_only_the_resources_of_the_selected_analyzer() {
    let temp = tempfile::tempdir().unwrap();
    let conllu = temp.path().join("input.conllu");
    std::fs::write(&conllu, "1\t猫\t猫\tNOUN\t_\t_\t0\troot\t_\t_\n\n").unwrap();
    for command in ["matches", "summarize", "tokenize", "coverage"] {
        let mut run = lingrep_without_dictionary();
        run.args([command, "--plan", "--json"]);
        if matches!(command, "matches" | "summarize") {
            run.args(["--pattern", "[]."]);
        }
        let output = run
            .arg(&conllu)
            .env("LINGREP_DICTIONARY_PATH", temp.path().join("missing.dic"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let data = &parse_jsonl(&output.stdout)[0]["data"];
        assert!(data["dictionary_path"].is_null());
    }
    let dictionary = temp.path().join("system_core.dic");
    std::fs::write(
        &dictionary,
        "plan checks paths without loading the dictionary",
    )
    .unwrap();
    let text_input = temp.path().join("native.txt");
    std::fs::write(&text_input, "猫。\n").unwrap();
    let sudachi = lingrep_without_dictionary()
        .args([
            "matches",
            "--plan",
            "--json",
            "--pattern",
            "[].",
            "--analyzer",
            "sudachi",
            "--sudachi-dict",
        ])
        .arg(&dictionary)
        .arg(&text_input)
        .env("LINGREP_DICTIONARY_PATH", temp.path().join("missing.dic"))
        .output()
        .unwrap();
    assert!(
        sudachi.status.success(),
        "{}",
        String::from_utf8_lossy(&sudachi.stderr)
    );
    assert_eq!(
        parse_jsonl(&sudachi.stdout)[0]["data"]["dictionary_path"],
        dictionary.display().to_string()
    );
    let directory = temp.path().join("directory.conllu");
    std::fs::create_dir(&directory).unwrap();
    let cached_plan = |root: &std::path::Path| {
        lingrep_without_dictionary()
            .args([
                "matches",
                "--cache",
                "--plan",
                "--json",
                "--pattern",
                "[].",
                "--dict-path",
            ])
            .arg(&dictionary)
            .arg(root)
            .output()
            .unwrap()
    };
    let cached = cached_plan(&directory);
    assert!(
        cached.status.success(),
        "{}",
        String::from_utf8_lossy(&cached.stderr)
    );
    let data = &parse_jsonl(&cached.stdout)[0]["data"];
    assert_eq!(data["input_kind"], "cached");
    assert_eq!(data["dictionary_path"], dictionary.display().to_string());
    assert_eq!(
        cached_plan(std::path::Path::new("-")).status.code(),
        Some(2)
    );
    let build_plan = |resource: &std::path::Path| {
        lingrep_without_dictionary()
            .args([
                "corpus",
                "build",
                "--plan",
                "--json",
                "--analyzer",
                "sudachi",
                "--sudachi-dict",
            ])
            .arg(resource)
            .arg(&text_input)
            .output()
            .unwrap()
    };
    let build = build_plan(&dictionary);
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let data = &parse_jsonl(&build.stdout)[0]["data"];
    assert_eq!(data["dictionary_path"], dictionary.display().to_string());
    assert_eq!(data["dictionary_source"], "argument");
    let missing = build_plan(&temp.path().join("missing/system_core.dic"));
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    let human = lingrep_without_dictionary()
        .args(["matches", "--plan", "--pattern", "[]."])
        .arg(&conllu)
        .output()
        .unwrap();
    assert!(human.status.success());
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("patterns: inline.lx"), "{human}");
    assert!(human.contains("settings:"), "{human}");
    assert!(!human.contains("limits: {"), "{human}");
    let config = temp.path().join("external.toml");
    std::fs::write(&config, "version = 1\nkind = 'protocol'\npython = 'python3'\nentrypoint = 'adapter.py'\nlanguage = 'en'\nschema = [{key = 'text', kind = 'scalar'}]\n").unwrap();
    let text = temp.path().join("input.txt");
    std::fs::write(&text, "hello\n").unwrap();
    let output = lingrep_without_dictionary()
        .args([
            "matches",
            "--plan",
            "--json",
            "--pattern",
            "[].",
            "--analyzer-config",
        ])
        .arg(&config)
        .arg(&text)
        .env("LINGREP_DICTIONARY_PATH", temp.path().join("missing.dic"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(parse_jsonl(&output.stdout)[0]["data"]["dictionary_path"].is_null());
}

#[test]
fn describe_lists_json_exactly_for_commands_that_accept_json() {
    use clap::CommandFactory as _;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    fn subcommand<'a>(command: &'a clap::Command, path: &str) -> &'a clap::Command {
        path.split(' ').fold(command, |command, name| {
            command.find_subcommand(name).unwrap()
        })
    }

    let root = lingrep::cli::Cli::command();
    let described = lingrep_without_dictionary()
        .args(["--json", "describe"])
        .output()
        .unwrap();
    assert!(described.status.success());
    let scratch = tempfile::tempdir().unwrap();
    let mut mismatches = Vec::new();
    for record in parse_jsonl(&described.stdout) {
        let path = record["data"]["command"].as_str().unwrap().to_owned();
        let command = subcommand(&root, &path);
        if command.has_subcommands() {
            continue;
        }
        let mut argv = vec!["--json".to_owned()];
        argv.extend(path.split(' ').map(str::to_owned));
        let group_members = command
            .get_groups()
            .filter(|group| group.is_required_set())
            .filter_map(|group| group.get_args().next().cloned())
            .collect::<Vec<_>>();
        for argument in command.get_arguments().filter(|argument| {
            argument.is_required_set() || group_members.contains(argument.get_id())
        }) {
            let placeholder = if path == "dictionary candidates"
                && matches!(argument.get_id().as_str(), "sentence" | "token")
            {
                "0"
            } else {
                "placeholder"
            };
            let value = argument.get_possible_values().first().map_or_else(
                || placeholder.to_owned(),
                |value| value.get_name().to_owned(),
            );
            if let Some(long) = argument.get_long() {
                argv.push(format!("--{long}"));
            }
            argv.push(value);
        }
        let parses = |argv: &[String]| {
            lingrep::cli::Cli::try_parse_from(
                std::iter::once("ling").chain(argv.iter().map(String::as_str)),
            )
            .map(drop)
            .map_err(|error| error.kind())
        };
        if parses(&argv) == Err(clap::error::ErrorKind::MissingRequiredArgument) {
            argv.extend(
                command
                    .get_positionals()
                    .filter(|argument| !argument.is_required_set())
                    .map(|_| "placeholder".to_owned()),
            );
        }
        assert_eq!(parses(&argv), Ok(()), "ling {argv:?}");
        let mut child =
            crate::support::under_open_file_limit(crate::support::lingrep_binary_path())
                .args(&argv)
                .current_dir(scratch.path())
                .env("HOME", scratch.path())
                .env("XDG_DATA_HOME", scratch.path())
                .env_remove("LINGREP_DICTIONARY_PATH")
                .env("HTTPS_PROXY", "http://127.0.0.1:9")
                .env("HTTP_PROXY", "http://127.0.0.1:9")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "ling {argv:?} did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let unsupported = parse_jsonl(&output.stderr)
            .iter()
            .any(|record| record["data"]["code"] == "unsupported_output");
        let listed = record["data"]["output_modes"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("json"));
        if listed == unsupported {
            mismatches.push(format!(
                "{path}: describe lists json: {listed}; ling {argv:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn self_upgrade_refuses_an_unmanaged_binary_before_fetching() {
    let output = lingrep_without_dictionary()
        .args(["self", "upgrade"])
        .env(
            "LING_DOWNLOAD_BASE",
            "https://invalid.invalid/releases/download",
        )
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("package manager"));
    let check = lingrep_without_dictionary()
        .args(["self", "upgrade", "--check"])
        .env(
            "LING_DOWNLOAD_BASE",
            "http://invalid.invalid/releases/download",
        )
        .output()
        .unwrap();
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stderr).contains("https://"));
}
