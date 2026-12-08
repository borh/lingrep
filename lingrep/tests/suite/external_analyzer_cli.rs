#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use crate::support::lingrep_std;
use std::process::Command;

#[test]
fn analyzer_file_runs_tokens_matches_and_prepared_builds() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    std::fs::copy(
        repository.join("lingrep-core/tests/fixtures/external_echo_adapter.py"),
        root.join("adapter.py"),
    )
    .unwrap();
    let python = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let python = String::from_utf8(python.stdout).unwrap();
    std::fs::write(root.join("analyzer.toml"), format!("version = 1\nkind = 'protocol'\npython = '{}'\nentrypoint = 'adapter.py'\nlanguage = 'en'\nschema = [{{ key = 'text', kind = 'scalar' }}]\n", python.trim())).unwrap();
    std::fs::write(root.join("input.txt"), "hello\nworld\n").unwrap();
    std::fs::write(root.join("query.lx"), "word := [text=hello].\n").unwrap();
    let mut direct_matches = Vec::new();
    for command in ["tokenize", "matches", "matches", "summarize", "coverage"] {
        let mut run = lingrep_std();
        run.current_dir(root).args([
            command,
            "--analyzer-config",
            "analyzer.toml",
            "--json",
            "--normalization",
            "none",
            "--batch-sentences",
            "1",
            "--batch-raw-bytes",
            "1",
        ]);
        if matches!(command, "matches" | "summarize") {
            run.args(["--patterns", "query.lx"]);
        }
        let output = run.arg("input.txt").output().unwrap();
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let records = String::from_utf8(output.stdout).unwrap();
        assert!(records.contains(if command == "coverage" {
            "text"
        } else {
            "hello"
        }));
        if command != "coverage" {
            assert!(records.contains("complete"));
        }
        if command == "matches" {
            direct_matches.push(
                records
                    .lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                    .filter(|record| record["type"] == "match")
                    .collect::<Vec<_>>(),
            );
        }
    }
    assert_eq!(direct_matches[0], direct_matches[1]);
    let output = lingrep_std()
        .current_dir(root)
        .args([
            "corpus",
            "build",
            "--batch-raw-bytes",
            "1",
            "--analyzer-config",
            "analyzer.toml",
            "--output",
            "./artifact",
            "input.txt",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (normalization, status, differences) in [
        ("none", 0, serde_json::json!([])),
        ("nfc", 1, serde_json::json!(["normalization"])),
    ] {
        let output = lingrep_std()
            .current_dir(root)
            .args([
                "doctor",
                "--json",
                "--analyzer-config",
                "analyzer.toml",
                "--normalization",
                normalization,
                "--probe-text",
                "hello",
                "--corpus",
                "./artifact",
                "--patterns",
                "query.lx",
            ])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(status),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let probes = report["data"]["probes"].as_array().unwrap();
        let analyzer = probes.iter().find(|p| p["kind"] == "analyzer").unwrap();
        assert_eq!(analyzer["ok"], true);
        assert_eq!(
            analyzer["evidence"]["analyzer"]["normalization"],
            normalization
        );
        let comparison = probes
            .iter()
            .find(|p| p["kind"] == "analyzer_identity")
            .unwrap();
        assert_eq!(comparison["evidence"]["differences"], differences);
    }
    let inspected = lingrep_std()
        .current_dir(root)
        .args(["corpus", "inspect", "--json", "artifact"])
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_str(
        std::str::from_utf8(&inspected.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(report["data"]["analyzer"]["segmentation"], "input");

    std::fs::remove_file(root.join("adapter.py")).unwrap();
    let output = lingrep_std()
        .current_dir(root)
        .args([
            "matches",
            "--corpus",
            "./artifact",
            "--patterns",
            "query.lx",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8(output.stdout).unwrap().contains("hello"));
}

fn corpus_adapter_fixture(batch_hook: &str, input: &str) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let adapter = std::fs::read_to_string(
        repository.join("lingrep-core/tests/fixtures/external_echo_adapter.py"),
    )
    .unwrap();
    let marker = "    elif kind == \"batch_end\":\n";
    assert!(adapter.contains(marker));
    std::fs::write(
        root.join("adapter.py"),
        adapter.replace(marker, &format!("{marker}{batch_hook}")),
    )
    .unwrap();
    let python = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let python = String::from_utf8(python.stdout).unwrap();
    std::fs::write(root.join("analyzer.toml"), format!("version = 1\nkind = 'protocol'\npython = '{}'\nentrypoint = 'adapter.py'\nlanguage = 'en'\nschema = [{{ key = 'text', kind = 'scalar' }}]\n", python.trim())).unwrap();
    std::fs::write(root.join("input.txt"), input).unwrap();
    directory
}

fn adapter_corpus_build(root: &std::path::Path) -> Command {
    let mut command = lingrep_std();
    command.current_dir(root).args([
        "corpus",
        "build",
        "--analyzer-config",
        "analyzer.toml",
        "--batch-sentences",
        "16",
        "--progress",
        "never",
        "input.txt",
    ]);
    command
}

#[test]
fn parallel_adapter_workers_preserve_the_prepared_artifact() {
    let input = (0..48)
        .map(|index| format!("word{index:02}\n"))
        .collect::<String>();
    let fixture = corpus_adapter_fixture(
        "        print(f'WORKER={os.getpid()}', file=sys.stderr, flush=True)\n",
        &input,
    );
    let root = fixture.path();
    for (artifact, workers) in [("serial", "1"), ("parallel", "4")] {
        let run = adapter_corpus_build(root)
            .args(["--adapter-workers", workers, "--output", artifact])
            .output()
            .unwrap();
        let stderr = String::from_utf8(run.stderr).unwrap();
        assert!(run.status.success(), "{stderr}");
        let pids = stderr
            .lines()
            .filter(|line| line.contains("WORKER="))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(pids.len(), workers.parse::<usize>().unwrap(), "{stderr}");
    }
    let serial = root.join("serial");
    let parallel = root.join("parallel");
    let names = |path: &std::path::Path| {
        std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let components = names(&serial);
    assert_eq!(components, names(&parallel));
    for name in components {
        let left = std::fs::read(serial.join(&name)).unwrap();
        let right = std::fs::read(parallel.join(&name)).unwrap();
        if name == "manifest.json" {
            let content = |bytes: &[u8]| {
                let mut manifest: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                let timestamp = manifest
                    .as_object_mut()
                    .unwrap()
                    .remove("build_timestamp_unix_seconds");
                assert!(timestamp.is_some());
                manifest
            };
            assert_eq!(content(&left), content(&right));
        } else {
            assert_eq!(left, right, "{name:?}");
        }
    }
}

#[test]
fn an_adapter_build_keeps_each_batch_within_the_raw_byte_limit() {
    let line = "x".repeat(501);
    let fixture = corpus_adapter_fixture("", &format!("{line}\n{line}\n{line}\n"));
    for workers in ["1", "2"] {
        let artifact = format!("bounded-{workers}");
        let run = adapter_corpus_build(fixture.path())
            .args(["--adapter-workers", workers, "--batch-raw-bytes", "1000"])
            .args(["--output", &artifact])
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn parallel_adapters_share_the_tokenized_byte_limit() {
    use lingrep_core::token_match::{BoundTokenSentence, TokenSchema};

    let schema = TokenSchema::from_keys(["text"]).unwrap();
    let projection = schema
        .bind_projection(schema.keys().iter().cloned())
        .unwrap();
    let one = BoundTokenSentence::from_projected_values(&projection, 1, vec![Some("word".into())])
        .unwrap()
        .resident_bytes()
        .unwrap();
    let limit = (6 * one).to_string();
    let fixture = corpus_adapter_fixture("", "one\ntwo\nxxx\nyyy\nzzz\nsix\nsev\neig\n");
    for workers in ["1", "2"] {
        let run = adapter_corpus_build(fixture.path())
            .args([
                "--adapter-workers",
                workers,
                "--max-tokenized-bytes",
                &limit,
                "--output",
                "over-budget",
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8(run.stderr).unwrap();
        assert_eq!(run.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("tokenized batch bytes"), "{stderr}");
        assert!(!fixture.path().join("over-budget").exists());
    }
}

#[test]
fn a_failing_adapter_cancels_its_peer_and_leaves_no_artifact() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let fixture = corpus_adapter_fixture(
        "        if documents[0]['text'] == 'hang':\n            with open('peer.pid', 'w') as peer:\n                peer.write(str(os.getpid()))\n            time.sleep(60)\n        else:\n            deadline = time.monotonic() + 5\n            while not os.path.exists('peer.pid') and time.monotonic() < deadline:\n                time.sleep(0.01)\n            if os.path.exists('peer.pid'):\n                print('not-json', flush=True)\n",
        "hang\nfail\n",
    );
    let root = fixture.path();
    let mut child = adapter_corpus_build(root)
        .args(["--adapter-workers", "2", "--output", "broken"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = crate::support::signal_child(&child, libc::SIGTERM);
            let exit_deadline = Instant::now() + Duration::from_secs(3);
            while child.try_wait().unwrap().is_none() && Instant::now() < exit_deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
                child.wait().unwrap();
            }
            panic!("adapter failure did not stop its peer");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("external morphology json error"),
        "{stderr}"
    );
    assert!(!root.join("broken").exists());
    let peer: i32 = std::fs::read_to_string(root.join("peer.pid"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(nix::sys::signal::kill(nix::unistd::Pid::from_raw(peer), None).is_err());
}

#[test]
fn invalid_analyzer_files_and_protocol_failures_publish_no_completion() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    std::fs::copy(
        repository.join("lingrep-core/tests/fixtures/external_echo_adapter.py"),
        root.join("adapter.py"),
    )
    .unwrap();
    let python = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let python = String::from_utf8(python.stdout).unwrap();
    std::fs::write(root.join("input.txt"), "hello\n").unwrap();
    for (mode, extra, expected) in [
        ("malformed", "", 1),
        ("nonzero", "", 1),
        ("echo", "unknown_option = true\n", 2),
        ("echo", "", 0),
    ] {
        let config = format!(
            "version = 1\nkind = 'protocol'\npython = '{}'\nentrypoint = 'adapter.py'\nlanguage = 'en'\nschema = [{{ key = 'text', kind = 'scalar' }}]\narguments = ['{mode}']\n{extra}",
            python.trim()
        );
        std::fs::write(root.join("analyzer.toml"), config).unwrap();
        let output = lingrep_std()
            .current_dir(root)
            .args([
                "tokenize",
                "--analyzer-config",
                "analyzer.toml",
                "--json",
                "input.txt",
            ])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let records = String::from_utf8(output.stdout).unwrap();
        assert_eq!(records.contains("\"type\":\"complete\""), expected == 0);
        for line in String::from_utf8_lossy(&output.stderr).lines() {
            serde_json::from_str::<serde_json::Value>(line).unwrap();
        }
    }
}

#[test]
fn signals_cancel_an_external_adapter_without_successful_completion() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    for (signal, expected) in [(libc::SIGINT, 130), (libc::SIGTERM, 143)] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let adapter = std::fs::read_to_string(repository.join("lingrep-core/tests/fixtures/external_echo_adapter.py")).unwrap().replace(
            "        if mode in {\"silent\", \"ignore_term_silent\"}:\n            time.sleep(60)",
            "        if mode in {\"silent\", \"ignore_term_silent\"}:\n            sys.stderr.write('ADAPTER_WAITING\\n')\n            sys.stderr.flush()\n            time.sleep(60)",
        );
        std::fs::write(root.join("adapter.py"), adapter).unwrap();
        let python = Command::new("python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .unwrap();
        let python = String::from_utf8(python.stdout).unwrap();
        std::fs::write(root.join("analyzer.toml"), format!("version = 1\nkind = 'protocol'\npython = '{}'\nentrypoint = 'adapter.py'\nlanguage = 'en'\nschema = [{{ key = 'text', kind = 'scalar' }}]\narguments = ['silent']\n", python.trim())).unwrap();
        std::fs::write(root.join("input.txt"), "hello\n").unwrap();
        for command in [
            &["tokenize"][..],
            &["corpus", "build", "--output", "cancelled"][..],
        ] {
            let mut child = lingrep_std()
                .current_dir(root)
                .args(command)
                .args(["--analyzer-config", "analyzer.toml", "--json", "input.txt"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let stderr = child.stderr.take().unwrap();
            let (sender, receiver) = std::sync::mpsc::channel();
            let reader = std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    let line = line.unwrap();
                    if line.contains("ADAPTER_WAITING") {
                        let _ = sender.send(());
                    }
                }
            });
            if receiver.recv_timeout(Duration::from_secs(10)).is_err() {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("adapter did not reach the blocked batch");
            }
            crate::support::signal_child(&child, signal).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("external analyzer ignored cancellation");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let output = child.wait_with_output().unwrap();
            reader.join().unwrap();
            assert_eq!(output.status.code(), Some(expected), "{command:?}");
            assert!(!String::from_utf8_lossy(&output.stdout).contains("\"type\":\"complete\""));
            assert!(!root.join("cancelled").exists());
        }
    }
}

#[test]
fn analyzer_file_preserves_the_selected_python_virtual_environment() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    assert!(
        Command::new("python3")
            .args(["-m", "venv", "--without-pip"])
            .arg(root.join("venv"))
            .status()
            .unwrap()
            .success()
    );
    let python = root.join("venv/bin/python");
    let site = Command::new(&python)
        .args([
            "-c",
            "import sysconfig; print(sysconfig.get_path('purelib'))",
        ])
        .output()
        .unwrap();
    let site = std::path::PathBuf::from(String::from_utf8(site.stdout).unwrap().trim());
    std::fs::write(site.join("cli_probe.py"), "VALUE = 1\n").unwrap();
    let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let adapter = std::fs::read_to_string(
        repository.join("lingrep-core/tests/fixtures/external_echo_adapter.py"),
    )
    .unwrap();
    std::fs::write(
        root.join("adapter.py"),
        format!("import cli_probe\n{adapter}"),
    )
    .unwrap();
    std::fs::write(root.join("analyzer.toml"), "version = 1\nkind = 'protocol'\npython = 'venv/bin/python'\nentrypoint = 'adapter.py'\nlanguage = 'en'\nschema = [{ key = 'text', kind = 'scalar' }]\n").unwrap();
    std::fs::write(root.join("input.txt"), "hello\n").unwrap();
    let output = lingrep_std()
        .current_dir(root)
        .args([
            "tokenize",
            "--analyzer-config",
            "analyzer.toml",
            "--json",
            "input.txt",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("hello"));
}

#[test]
fn stanza_file_loads_its_sealed_schema_and_supported_provider_settings() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::create_dir_all(root.join("adapter/bin")).unwrap();
    std::fs::create_dir_all(root.join("adapter/src")).unwrap();
    std::fs::create_dir_all(root.join("adapter-protocol/src")).unwrap();
    std::fs::write(
        root.join("adapter-protocol/pyproject.toml"),
        "protocol fixture",
    )
    .unwrap();
    std::fs::write(root.join("adapter-protocol/src/__init__.py"), "").unwrap();
    std::fs::create_dir_all(root.join("model")).unwrap();
    let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    std::fs::copy(
        repository.join("lingrep-core/tests/fixtures/external_echo_adapter.py"),
        root.join("adapter/bin/lingrep-stanza-adapter"),
    )
    .unwrap();
    for path in [
        "adapter/pyproject.toml",
        "adapter/uv.lock",
        "adapter/src/__init__.py",
    ] {
        std::fs::write(root.join(path), "").unwrap();
    }
    let profile = serde_json::json!({
        "language": "fr",
        "selections": { "morphology/input": { "schema": [{ "key": "text", "kind": "scalar" }], "boundary_policy": "input-v1" } },
        "selection_digests": { "morphology/input": "00".repeat(32) }
    });
    std::fs::write(
        root.join("model/lingrep-stanza-model.json"),
        serde_json::to_vec(&profile).unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("model/resources.json"), "{}").unwrap();
    let python = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let python = String::from_utf8(python.stdout).unwrap();
    std::fs::write(root.join("analyzer.toml"), format!("version = 1\nkind = 'stanza'\npython = '{}'\nentrypoint = 'adapter/bin/lingrep-stanza-adapter'\nmodel = 'model'\n", python.trim())).unwrap();
    std::fs::write(root.join("input.txt"), "bonjour\n").unwrap();
    let output = lingrep_std()
        .current_dir(root)
        .args([
            "tokenize",
            "--analyzer-config",
            "analyzer.toml",
            "--json",
            "input.txt",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = String::from_utf8(output.stdout).unwrap();
    assert!(records.contains("bonjour"));
    assert!(records.contains("\"family\":\"stanza\""));
}

#[test]
fn missing_analyzer_file_reports_its_path_before_reading_stdin() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing-analyzer.toml");
    let output = lingrep_std()
        .args(["tokenize", "--analyzer-config"])
        .arg(&missing)
        .args(["--json", "-"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing-analyzer.toml"));
    assert!(output.stdout.is_empty());
}

#[test]
#[ignore = "requires installed spaCy adapter wheel, protocol wheel and ja_ginza"]
fn installed_spacy_setup_produces_a_reusable_verified_analyzer() {
    installed_setup_case(
        "spacy",
        &["--model", "ja_ginza", "--probe-text", "猫が走る。"],
        "猫が走る。\n",
    );
}

#[test]
#[ignore = "requires installed Stanza adapter wheel and downloaded French GSD resources"]
fn installed_stanza_setup_produces_a_reusable_verified_analyzer() {
    installed_setup_case(
        "stanza",
        &[
            "--language",
            "fr",
            "--package",
            "tokenize=gsd",
            "--package",
            "mwt=gsd",
            "--package",
            "pos=gsd_nocharlm",
            "--package",
            "lemma=gsd_nocharlm",
            "--probe-text",
            "Je mange du pain.",
        ],
        "Je mange du pain.\n",
    );
}

fn installed_setup_case(kind: &str, arguments: &[&str], input: &str) {
    let variable = format!("LINGREP_{}_ADAPTER_PYTHON", kind.to_uppercase());
    let python = std::env::var(&variable).expect("installed-wheel Python environment");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bundle = root.join("analyzer");
    let setup = || {
        Command::new(&python).current_dir(root)
            .args(["-c", &format!("from lingrep_adapter_protocol.setup import setup; import sys; raise SystemExit(setup('{kind}', sys.argv[1:]))")])
            .args(arguments).arg("--output").arg(&bundle).output().unwrap()
    };
    let first = setup();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let profile = std::fs::read(bundle.join(format!("model/lingrep-{kind}-model.json"))).unwrap();
    let second = setup();
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(first.stdout, second.stdout);
    assert_eq!(
        profile,
        std::fs::read(bundle.join(format!("model/lingrep-{kind}-model.json"))).unwrap()
    );
    std::fs::write(root.join("input.txt"), input).unwrap();
    let query = |command: &str| {
        lingrep_std()
            .current_dir(root)
            .args([command, "--json", "--analyzer-config"])
            .arg(bundle.join("analyzer.toml"))
            .args(["--pattern", "word := [upos=NOUN].", "input.txt"])
            .output()
            .unwrap()
    };
    let mut identity = None;
    for command in ["matches", "summarize"] {
        let output = query(command);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("\"complete\""));
        let run: serde_json::Value =
            serde_json::from_slice(output.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap();
        identity = Some(run["data"]["analyzer"]["semantic_identity"].clone());
    }
    let package = bundle.join(format!(
        "{kind}-adapter/src/lingrep_{kind}_adapter/adapter.py"
    ));
    let original = std::fs::read(&package).unwrap();
    let mut changed = original.clone();
    changed.extend_from_slice(b"\n");
    std::fs::write(&package, changed).unwrap();
    let altered = query("matches");
    assert!(
        altered.status.success(),
        "{}",
        String::from_utf8_lossy(&altered.stderr)
    );
    let run: serde_json::Value =
        serde_json::from_slice(altered.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap();
    assert_ne!(
        Some(run["data"]["analyzer"]["semantic_identity"].clone()),
        identity
    );
    std::fs::write(&package, original).unwrap();
}

#[test]
fn tei_source_annotations_compose_with_external_tokens_and_change_analysis_identity() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    std::fs::copy(
        repository.join("lingrep-core/tests/fixtures/external_echo_adapter.py"),
        root.join("adapter.py"),
    )
    .unwrap();
    let python = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let python = String::from_utf8(python.stdout).unwrap();
    std::fs::write(root.join("analyzer.toml"), format!("version = 1\nkind = 'protocol'\npython = '{}'\nentrypoint = 'adapter.py'\nlanguage = 'en'\nschema = [{{ key = 'text', kind = 'scalar' }}]\n", python.trim())).unwrap();
    let mut results = Vec::new();
    let mut identities = Vec::new();
    for reading in ["hello", "greeting"] {
        std::fs::write(root.join("input.xml"), format!("<TEI xmlns='http://www.tei-c.org/ns/1.0'><text><body><p><ruby><rb>hello</rb><rt>{reading}</rt></ruby></p></body></text></TEI>")).unwrap();
        let output = lingrep_std()
            .current_dir(root)
            .args([
                "matches",
                "--json",
                "--analyzer-config",
                "analyzer.toml",
                "--input-format",
                "tei",
                "--pattern",
                "p := (?<whole> [tei.ruby has any {hello,greeting}]).",
                "input.xml",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let events = output
            .stdout
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        let records = events
            .iter()
            .filter(|e| e["type"] == "match")
            .map(|e| e["data"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            records.len(),
            1,
            "reading={reading}; {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(records[0]["surface"], "hello");
        assert_eq!(
            records[0]["char_span"],
            serde_json::json!({"start":0,"end":5})
        );
        let complete = &events.last().unwrap()["data"];
        identities.push((
            complete["source_identity"].clone(),
            complete["analysis_identity"].clone(),
        ));
        results.push(records);
        if reading == "hello" {
            let output = lingrep_std()
                .current_dir(root)
                .args([
                    "corpus",
                    "build",
                    "--analyzer-config",
                    "analyzer.toml",
                    "--input-format",
                    "tei",
                    "--output",
                    "./artifact",
                    "input.xml",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    assert_ne!(identities[0].0, identities[1].0);
    assert_ne!(identities[0].1, identities[1].1);
    let output = lingrep_std()
        .current_dir(root)
        .args([
            "matches",
            "--json",
            "--corpus",
            "./artifact",
            "--pattern",
            "p := (?<whole> [tei.ruby has hello]).",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = output
        .stdout
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>()
        .into_iter()
        .filter(|e| e["type"] == "match")
        .map(|e| e["data"].clone())
        .collect::<Vec<_>>();
    assert_eq!(results[0], records);
}

#[test]
fn graph_norm_keys_group_orthographic_variants_in_direct_and_prepared_summaries() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let adapter = include_str!("../../../lingrep-core/tests/fixtures/external_echo_adapter.py")
        .replace(
            "            for attribute in header[\"projection\"]:\n                values.append(text if attribute[\"key\"] == \"text\" else None)",
            "            for index, surface in enumerate([text[:1], text[1:]]):\n                row = {'text': surface, 'norm': '声' if index == 0 else '言う', 'upos': 'NOUN' if index == 0 else 'VERB', 'dep.head': '2' if index == 0 else '0', 'dep.rel': 'obj' if index == 0 else 'root', 'protocol.flags': ['first'] if index == 0 else []}\n                values.extend(row[attribute['key']] for attribute in header['projection'])",
        )
        .replace("\"word_count\": 1", "\"word_count\": 2")
        .replace("\"surface_ranges\": [[0, len(text.encode(\"utf-8\"))]]", "\"surface_ranges\": [[0, 3], [3, len(text.encode(\"utf-8\"))]]");
    std::fs::write(root.join("adapter.py"), adapter).unwrap();
    let python = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let python = String::from_utf8(python.stdout).unwrap();
    let schema = ["text", "norm", "upos", "dep.head", "dep.rel"]
        .map(|key| format!("{{key = '{key}', kind = 'scalar'}}"))
        .join(",");
    let schema = format!("{schema},{{key = 'protocol.flags', kind = 'string_set'}}");
    std::fs::write(root.join("analyzer.toml"), format!("version = 1\nkind = 'protocol'\npython = '{}'\nentrypoint = 'adapter.py'\nlanguage = 'ja'\nschema = [{schema}]\n", python.trim())).unwrap();
    std::fs::write(root.join("input.txt"), "声云う\n声いう\n声言う\n").unwrap();
    std::fs::write(
        root.join("query.lx"),
        "key: [$v.norm]\npattern p := (?<n> [upos=NOUN & protocol.flags has first]) where (?<v> [upos=VERB]) -[obj]-> $n.\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = lingrep_std().current_dir(root).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let summaries = |bytes: Vec<u8>| {
        String::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|row| row["type"] == "summary")
            .map(|row| row["data"].clone())
            .collect::<Vec<_>>()
    };
    let direct = summaries(run(&[
        "summarize",
        "--patterns",
        "query.lx",
        "--analyzer-config",
        "analyzer.toml",
        "--normalization",
        "none",
        "--json",
        "input.txt",
    ]));
    assert_eq!(direct.len(), 1);
    assert_eq!(
        direct[0]["group"]["fields"],
        serde_json::json!([{"kind":"scalar", "name":"$v.norm", "value":"言う"}])
    );
    assert_eq!(direct[0]["count"], 3);
    let check = |claim: &str, body: &str| {
        let output = lingrep_std()
            .current_dir(root)
            .args([
                "check",
                "--json",
                "--verify-examples",
                "--analyzer-config",
                "analyzer.toml",
                "--pattern",
            ])
            .arg(format!("{claim}: [\"声云う\"] pattern p := {body}."))
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
        (output.status.code(), report["data"]["examples"].clone())
    };
    let dependency =
        "(?<n> [upos=NOUN & protocol.flags has first]) where (?<v> [upos=VERB]) -[obj]-> $n";
    let (status, report) = check("examples", dependency);
    assert_eq!(status, Some(0), "{report}");
    assert_eq!(report["checked"], 1);
    assert_eq!(report["failures"], serde_json::json!([]));

    let (status, report) = check("counterexamples", dependency);
    assert_eq!(status, Some(1), "{report}");
    assert_eq!(report["failures"][0]["kind"], "unexpected_match");

    let (status, report) = check("examples", "[upos=ADJ]");
    assert_eq!(status, Some(1), "{report}");
    let attempt = &report["failures"][0]["explanation"]["attempt"];
    assert_eq!(attempt["token"], "声");
    assert_eq!(attempt["tests"][0]["actual"], "NOUN");

    run(&[
        "corpus",
        "build",
        "--analyzer-config",
        "analyzer.toml",
        "--normalization",
        "none",
        "--output",
        "./artifact",
        "input.txt",
    ]);
    std::fs::remove_file(root.join("adapter.py")).unwrap();
    let prepared = summaries(run(&[
        "summarize",
        "--patterns",
        "query.lx",
        "--corpus",
        "./artifact",
        "--json",
    ]));
    assert_eq!(prepared, direct);
}

#[test]
fn unsupported_analyzer_config_error_includes_path_version_and_recovery() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("analyzer.toml");
    std::fs::write(
        &config,
        "version = 77\nkind = 'protocol'\npython = 'python'\nentrypoint = 'adapter.py'\n",
    )
    .unwrap();
    let input = directory.path().join("input.txt");
    std::fs::write(&input, "hello\n").unwrap();
    let output = lingrep_std()
        .args(["tokenize", "--json", "--analyzer-config"])
        .arg(&config)
        .arg(&input)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    for detail in [
        "analyzer.toml",
        "version 77",
        "expected 1",
        "--analyzer-config",
        "new --output",
    ] {
        assert!(stderr.contains(detail), "{stderr}");
    }
}

/// A protocol adapter reads the folded view of each line; lingrep maps its
/// token ranges back to the source, publishes each source slice as `surface`
/// and its folded key as `text`, directly and in a prepared corpus.
#[test]
fn an_adapter_reads_the_folded_view_and_tokens_carry_the_exact_source_surface() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let adapter = include_str!("../../../lingrep-core/tests/fixtures/external_echo_adapter.py")
        .replace(
            "            for attribute in header[\"projection\"]:\n                values.append(text if attribute[\"key\"] == \"text\" else None)",
            "            for surface in [text[:1], text[1:]]:\n                values.extend(surface if attribute['key'] == 'text' else None for attribute in header['projection'])",
        )
        .replace("\"word_count\": 1", "\"word_count\": 2")
        .replace(
            "\"surface_ranges\": [[0, len(text.encode(\"utf-8\"))]]",
            "\"surface_ranges\": [[0, len(text[:1].encode('utf-8'))], [len(text[:1].encode('utf-8')), len(text.encode('utf-8'))]]",
        );
    std::fs::write(root.join("adapter.py"), adapter).unwrap();
    let python = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let python = String::from_utf8(python.stdout).unwrap();
    std::fs::write(root.join("analyzer.toml"), format!("version = 1\nkind = 'protocol'\npython = '{}'\nentrypoint = 'adapter.py'\nlanguage = 'ja'\nschema = [{{ key = 'text', kind = 'scalar' }}]\n", python.trim())).unwrap();
    std::fs::write(root.join("input.txt"), "ｶﾞﾗｽ\n葛\u{E0100}城\nＮＨＫ\n").unwrap();
    std::fs::write(
        root.join("query.lx"),
        "g := [text=ｶﾞ] [text=ﾗｽ].\nh := [text=Ｎ].\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = lingrep_std().current_dir(root).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("text_unfolded"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter(|line| line.starts_with('{'))
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let rows: Vec<Vec<(String, String)>> = run(&[
        "--json",
        "tokenize",
        "--analyzer-config",
        "analyzer.toml",
        "input.txt",
    ])
    .into_iter()
    .filter(|event| event["type"] == "sentence")
    .map(|event| {
        event["data"]["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .map(|token| {
                let attribute = |key: &str| token["attributes"][key].as_str().unwrap().to_owned();
                (attribute("surface"), attribute("text"))
            })
            .collect()
    })
    .collect();
    let expected = [
        [("ｶﾞ", "ガ"), ("ﾗｽ", "ラス")],
        [("葛\u{E0100}", "葛"), ("城", "城")],
        [("Ｎ", "N"), ("ＨＫ", "HK")],
    ]
    .map(|row| {
        row.map(|(surface, text)| (surface.to_owned(), text.to_owned()))
            .to_vec()
    });
    assert_eq!(rows, expected);

    let matches = |records: Vec<serde_json::Value>| {
        records
            .into_iter()
            .filter(|event| event["type"] == "match")
            .map(|event| event["data"].clone())
            .collect::<Vec<_>>()
    };
    let direct = matches(run(&[
        "--json",
        "matches",
        "--analyzer-config",
        "analyzer.toml",
        "--patterns",
        "query.lx",
        "input.txt",
    ]));
    let published: Vec<_> = direct
        .iter()
        .map(|record| {
            (
                record["pattern"].as_str().unwrap().to_owned(),
                record["surface"].as_str().unwrap().to_owned(),
                record["char_span"].clone(),
            )
        })
        .collect();
    assert_eq!(
        published,
        [
            ("g", "ｶﾞﾗｽ", serde_json::json!({"start": 0, "end": 4})),
            ("h", "Ｎ", serde_json::json!({"start": 0, "end": 1})),
        ]
        .map(|(pattern, surface, span)| (pattern.to_owned(), surface.to_owned(), span))
    );
    run(&[
        "corpus",
        "build",
        "--analyzer-config",
        "analyzer.toml",
        "--output",
        "./artifact",
        "input.txt",
    ]);
    std::fs::remove_file(root.join("adapter.py")).unwrap();
    let prepared = matches(run(&[
        "--json",
        "matches",
        "--corpus",
        "./artifact",
        "--patterns",
        "query.lx",
    ]));
    assert_eq!(prepared, direct);
}
