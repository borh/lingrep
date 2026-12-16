#!/usr/bin/env python3
"""Compare two optimized ling binaries on one prepared corpus on Linux."""

import argparse
import hashlib
import json
import os
import platform
import subprocess
import tempfile
import time
from pathlib import Path

ABSENT = "absent := [upos=VERB]."
QUERIES = {
    "zero": [ABSENT],
    "unique": [ABSENT, "--by-metadata", "@document.newdoc_id"],
    "repeated": ["noun := [upos=NOUN].", "--by-metadata", "@document.author"],
    "table": ["key: [text, lemma]\npattern noun := [upos=NOUN]."],
    "unidic": ["reading := [unidic.lemma=猫 & unidic.pron=ネコ & luw.lemma=猫]."],
    "sections": ["word := [].", "--by-section"],
}


def sha256(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def table_snapshot(table):
    if not (table / "header.json").is_file():
        raise ValueError("missing count table")
    return {path.name: sha256(path) for path in table.iterdir()}


def validate(mode, stream):
    unique = section_total = 0
    repeated = False
    last = None
    for line in stream:
        last = json.loads(line)
        data = last["data"]
        if last["type"] == "metadata_value" and data["value"] is not None:
            unique += data["documents_admitted"] == 1
            repeated |= data["documents_admitted"] > 1
        if last["type"] == "section":
            section_total += data["sentences_admitted"]
    if not last or last["type"] != "complete" or last["data"]["coverage"] != "full":
        raise ValueError("incomplete output")
    if mode == "open":
        return
    counts = last["data"]["counters"]
    if not counts["sentences_admitted"]:
        raise ValueError("empty corpus")
    if (counts["matches_found"] == 0) != (mode in ("zero", "unique")):
        raise ValueError(f"unexpected match count for {mode}")
    if mode == "unique" and unique != counts["documents_admitted"]:
        raise ValueError("expected one unique newdoc_id per document")
    if mode == "repeated" and not repeated:
        raise ValueError("expected a repeated author")
    if mode == "sections" and section_total <= counts["sentences_admitted"]:
        raise ValueError("expected overlapping sections")


def blocks(rows, metric):
    return [
        [row[metric] for arm in "ab" for row in rows[i : i + 4] if row["arm"] == arm]
        for i in range(0, len(rows), 4)
    ]


def sample_memory(process):
    peak = {}
    while process.poll() is None:
        try:
            status = Path(f"/proc/{process.pid}/status").read_text()
        except FileNotFoundError:
            break
        for line in status.splitlines():
            key, _, value = line.partition(":")
            if key in ("RssAnon", "RssFile", "RssShmem"):
                peak[key] = max(peak.get(key, 0), int(value.split()[0]))
        time.sleep(0.005)
    if process.wait():
        raise subprocess.CalledProcessError(process.returncode, process.args)
    return peak


def run(args, binary, directory, *, warmup=False, report=None):
    table = directory / "counts.lingtable"
    command = [binary, "--json"]
    if args.mode == "open":
        command += ["corpus", "inspect", args.corpus]
    else:
        command += [
            "summarize",
            "--corpus",
            args.corpus,
            "--workers",
            "1",
            "--progress",
            "never",
            "--pattern",
            *QUERIES[args.mode],
        ]
        if args.mode == "table":
            command += ["--write-table", table]
    env = os.environ.copy()
    env.pop("LINGREP_PIPELINE_WORK", None)
    if report:
        env["LINGREP_PIPELINE_WORK"] = str(report)
    with tempfile.TemporaryFile(dir=directory) as output:
        start = time.perf_counter()
        with subprocess.Popen(command, env=env, stdout=output) as process:
            if warmup:
                result = {"sampled_kib": sample_memory(process)}
            else:
                _, status, usage = os.wait4(process.pid, 0)
                elapsed = time.perf_counter() - start
                process.returncode = os.waitstatus_to_exitcode(status)
                if process.returncode:
                    raise subprocess.CalledProcessError(process.returncode, command)
                result = {
                    "wall_seconds": elapsed,
                    "user_seconds": usage.ru_utime,
                    "peak_rss_kib": usage.ru_maxrss,
                }
        if warmup:
            output.seek(0)
            validate(args.mode, output)
        output.seek(0)
        digest = subprocess.check_output(
            [args.estimator, "digest-stream"], stdin=output, text=True
        ).strip()
    return result, (digest, table_snapshot(table) if args.mode == "table" else None)


def compare(args):
    if args.blocks < 3:
        raise ValueError("choose at least three balanced blocks")
    if args.mode == "open" and not (args.corpus / "postings.v1").is_file():
        raise ValueError("open requires an artifact with postings")
    os.sched_setaffinity(0, {args.cpu})
    output = args.output
    binaries = {"a": args.baseline.resolve(), "b": args.candidate.resolve()}
    if args.instrumented:
        binaries["work"] = args.instrumented.resolve()
    paths = [
        *binaries.values(),
        args.estimator,
        args.corpus / "manifest.json",
        Path(__file__),
    ]
    hashes = {str(path.resolve()): sha256(path) for path in paths}
    order = ["abba" if i % 2 == 0 else "baab" for i in range(args.blocks)]
    output.mkdir()
    plan = {
        "mode": args.mode,
        "query": QUERIES.get(args.mode),
        "corpus": args.corpus.resolve(),
        "binaries": binaries,
        "sha256": hashes,
        "cpu": args.cpu,
        "host": platform.uname(),
        "order": order,
    }
    (output / "plan.json").write_text(json.dumps(plan, default=str, indent=2))
    reference = None
    rows = []
    for block, sequence in enumerate([list(binaries), *order], -1):
        for arm in sequence:
            with tempfile.TemporaryDirectory(dir=output) as directory:
                report = output / "work.json" if arm == "work" else None
                row, identity = run(
                    args,
                    binaries[arm],
                    Path(directory),
                    warmup=block < 0,
                    report=report,
                )
            if report and not report.is_file():
                raise ValueError(
                    "build the counter binary with --features bench-instrumentation"
                )
            if reference is None:
                reference = identity
                (output / "reference.json").write_text(json.dumps(identity, indent=2))
            if identity != reference:
                raise ValueError(f"output changed in block {block}, arm {arm}")
            row.update(arm=arm, block=block)
            with (output / "runs.jsonl").open("a") as log:
                print(json.dumps(row), file=log)
            if block >= 0:
                rows.append(row)
    for path, expected in hashes.items():
        if sha256(Path(path)) != expected:
            raise ValueError(f"{path} changed during measurement")
    estimates = {}
    for metric in ("wall_seconds", "peak_rss_kib"):
        observations = output / f"{metric}.json"
        observations.write_text(json.dumps(blocks(rows, metric)))
        estimates[metric] = json.loads(
            subprocess.check_output([args.estimator, "estimate", observations])
        )
    result = json.dumps(estimates, indent=2)
    (output / "report.json").write_text(result)
    print(result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["open", *QUERIES])
    parser.add_argument("corpus", type=Path)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--estimator", type=Path, required=True, help="lingrep-perf with screen"
    )
    parser.add_argument(
        "--instrumented", type=Path, help="untimed ling with bench-instrumentation"
    )
    parser.add_argument("--blocks", type=int, default=5)
    args = parser.parse_args()
    args.estimator = args.estimator.resolve()
    compare(args)


if __name__ == "__main__":
    main()
