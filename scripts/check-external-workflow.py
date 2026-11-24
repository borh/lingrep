"""Check prepared matching and the browser sample endpoint with a locked adapter."""

import argparse
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
import urllib.parse
import urllib.request
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SPLIT_TEXT = "猫が走る。犬が眠る。"
PATTERN = "word := (?<animal> [text in {猫, 犬, 鳥}])."


def stage_bundle(directory, family, python, model):
    for project in (f"{family}-adapter", "adapter-protocol"):
        source = ROOT / "python" / project
        destination = directory / project
        destination.mkdir()
        for name in ("bin", "src", "pyproject.toml", "uv.lock"):
            path = source / name
            if path.is_dir():
                shutil.copytree(
                    path,
                    destination / name,
                    ignore=shutil.ignore_patterns("__pycache__", "*.pyc"),
                )
            elif path.is_file():
                shutil.copy2(path, destination / name)

    entrypoint = Path(f"{family}-adapter/bin/lingrep-{family}-adapter")
    if family == "spacy":
        environment = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}
        subprocess.run(
            [
                python,
                "-c",
                (
                    "import sys; from pathlib import Path; "
                    "from lingrep_spacy_adapter.bundle import save_model; "
                    "save_model(sys.argv[1], Path('model'))"
                ),
                model,
            ],
            cwd=directory,
            env=environment,
            check=True,
            timeout=120,
        )
        subprocess.run(
            [
                python,
                entrypoint,
                "--model-root",
                "model",
                "--backend",
                "cpu",
                "--prepare",
                "--probe-text",
                SPLIT_TEXT,
            ],
            cwd=directory,
            env=environment,
            check=True,
            timeout=120,
        )
    else:
        shutil.copytree(model, directory / "model")

    config = directory / "analyzer.toml"
    config.write_text(
        f'version = 1\nkind = "{family}"\npython = {json.dumps(python)}\n'
        f'entrypoint = "{entrypoint}"\nmodel = "model"\nbackend = "cpu"\n',
        encoding="utf-8",
    )
    return config


@contextmanager
def serve(ling, artifact, graph_artifact, config, log_path):
    with log_path.open("w", encoding="utf-8") as log:
        server = subprocess.Popen(
            [
                ling,
                "serve",
                "--port",
                "0",
                "--corpus",
                f"demo={artifact}",
                "--corpus",
                f"graph={graph_artifact}",
                "--sample-analyzer-config",
                config,
            ],
            stdout=log,
            stderr=subprocess.STDOUT,
            env={**os.environ, "NO_COLOR": "1"},
        )
        try:
            deadline = time.monotonic() + 30
            while server.poll() is None and time.monotonic() < deadline:
                address = re.search(
                    r"127\.0\.0\.1:\d+", log_path.read_text(encoding="utf-8")
                )
                if address:
                    yield f"http://{address[0]}"
                    return
                time.sleep(0.05)
            raise RuntimeError(f"Sample server failed to start\n{log_path.read_text()}")
        finally:
            if server.poll() is None:
                server.terminate()
            try:
                server.wait(timeout=15)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()


def post_sample(base, text, sentence=None, *, corpus="demo", pattern=PATTERN):
    form = {"corpus": corpus, "pattern": pattern, "sample": text}
    if sentence is not None:
        form["corpus_sentence"] = sentence
    body = urllib.parse.urlencode(form).encode()
    with urllib.request.urlopen(f"{base}/api/sample", body, timeout=35) as response:
        return response.read().decode()


def check_workflow(ling, directory, config):
    def run(*arguments):
        result = subprocess.run(
            [ling, *arguments], check=False, capture_output=True, text=True, timeout=90
        )
        if result.returncode:
            raise RuntimeError(f"{arguments!r}\n{result.stdout}\n{result.stderr}")
        return [json.loads(line) for line in result.stdout.splitlines()]

    def matches(*arguments):
        return [
            row["data"]
            for row in run("matches", "--json", "--pattern", PATTERN, *arguments)
            if row["type"] == "match"
        ]

    source = directory / "input.jsonl"
    source.write_text(
        json.dumps({"sentences": [SPLIT_TEXT, "鳥が飛ぶ。"]}, ensure_ascii=False)
        + "\n",
        encoding="utf-8",
    )
    artifact = directory / "prepared.lingcorpus"
    raw = (
        "--analyzer-config",
        config,
        "--segmentation",
        "analyzer",
        "--normalization",
        "nfc",
        source,
    )
    direct = matches(*raw)
    assert len(direct) == 3, direct
    run("corpus", "build", "--json", "--output", artifact, *raw)
    run("corpus", "inspect", "--json", "--verify", artifact)
    assert matches("--corpus", artifact) == direct
    assert matches("--cache", *raw) == direct
    doctor = run(
        "doctor",
        "--json",
        "--analyzer-config",
        config,
        "--segmentation",
        "analyzer",
        "--normalization",
        "nfc",
        "--probe-text",
        SPLIT_TEXT,
        "--corpus",
        artifact,
    )[0]["data"]
    assert doctor["ready"], doctor
    assert doctor["probes"][0]["evidence"]["sentences"] == 2, doctor

    graph = directory / "input.conllu"
    graph.write_text(
        "# text = They do\n"
        "1\tThey\tthey\tPRON\tPRP\t_\t2\tnsubj\t2:nsubj|2.1:nsubj\t_\n"
        "2\tdo\tdo\tVERB\tVBP\t_\t0\troot\t0:root\t_\n"
        "2.1\tdid\tdo\tVERB\tVBD\t_\t_\t_\t0:root\t_\n\n",
        encoding="utf-8",
    )
    graph_artifact = directory / "graph.lingcorpus"
    run("corpus", "build", "--json", "--output", graph_artifact, graph)

    with serve(ling, artifact, graph_artifact, config, directory / "web.log") as base:
        stored = post_sample(base, "猫が走る。", sentence=0)
        assert "data-sample-stored" in stored and 'data-matches="1"' in stored, stored
        edited = post_sample(base, "犬が眠る。鳥が飛ぶ。")
        assert 'data-i18n="sample.corpus_analyzer_match"' in edited, edited
        assert 'data-matches="2"' in edited, edited
        assert post_sample(base, "猫が走る。", sentence=0) == stored
        enhanced = post_sample(
            base,
            "They do",
            sentence=0,
            corpus="graph",
            pattern=(
                "elided := (?<argument> [upos=PRON]) "
                "where (?<predicate> [node.kind=empty]) -[enhanced nsubj as $role]-> $argument."
            ),
        )
        assert "data-sample-stored" in enhanced and 'data-matches="1"' in enhanced, (
            enhanced
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ling", type=Path)
    parser.add_argument("family", choices=("spacy", "stanza"))
    parser.add_argument("python")
    parser.add_argument(
        "model", help="Installed GiNZA package name or staged Stanza model path"
    )
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="ling-adapter-workflow-") as temporary:
        directory = Path(temporary)
        config = stage_bundle(directory, args.family, args.python, args.model)
        check_workflow(args.ling.resolve(), directory, config)
    print(
        f"{args.family}: direct, prepared, cached, doctor, and stored/live sample checks passed"
    )


if __name__ == "__main__":
    main()
