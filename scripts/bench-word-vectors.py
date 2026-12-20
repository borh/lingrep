#!/usr/bin/env python3
"""Compare text and packed neighbors queries in five balanced blocks per mode."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile


def run(binary, table, flags, word, timing):
    command = [binary, "--json", "neighbors", "--vectors", table, *flags, word]
    env = dict(os.environ, RAYON_NUM_THREADS="8")
    if timing:
        gnu_time, log = timing
        command = [gnu_time, "-f", "%e %U %M", "-o", log, *command]
    records = [
        json.loads(line)
        for line in subprocess.check_output(command, env=env).splitlines()
    ]
    identity = records[0]["data"].pop("blake3")
    records[0]["data"].pop("vectors")
    measurement = tuple(map(float, log.read_text().split())) if timing else None
    return identity, records, measurement


def compare_block(arms, flags, word, timing, order, expected):
    samples = [[], []]
    for arm in order:
        _, records, measurement = run(*arms[arm], flags, word, timing)
        if records != expected:
            raise ValueError(f"neighbor records changed for {word} with {flags}")
        samples[arm].append(measurement)
    return [tuple(map(statistics.mean, zip(*arm))) for arm in samples]


def ratio_interval(ratios):
    logs = [math.log(value) for value in ratios]
    mean = statistics.mean(logs)
    # Two-sided 95% Student t interval (df=4, t=2.776) over five independent block log-ratios.
    margin = 2.776 * statistics.stdev(logs) / math.sqrt(len(logs))
    return tuple(math.exp(value) for value in (mean, mean - margin, mean + margin))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("text_bundle", type=Path)
    parser.add_argument("packed_bundle", type=Path)
    parser.add_argument("--word", default="研究")
    args = parser.parse_args()
    gnu_time = shutil.which("time")
    if not gnu_time:
        parser.error("GNU time is required")
    arms = [
        (args.baseline.resolve(), args.text_bundle),
        (args.candidate.resolve(), args.packed_bundle),
    ]
    modes = {
        "ranked": ["--top", "20"],
        "threshold": ["--min-similarity", "0.7"],
    }
    with tempfile.TemporaryDirectory() as folder:
        timing = gnu_time, Path(folder) / "time"
        for name, flags in modes.items():
            text_id, expected, _ = run(*arms[0], flags, args.word, None)
            packed_id, actual, _ = run(*arms[1], flags, args.word, None)
            if expected != actual:
                raise ValueError(f"neighbor records changed for {args.word} with {flags}")
            print(name, "identities", text_id, packed_id, flush=True)
            blocks = [
                compare_block(arms, flags, args.word, timing, order, expected)
                for order in ([0, 1, 1, 0], [1, 0, 0, 1]) * 2 + ([0, 1, 1, 0],)
            ]
            for index, block in enumerate(blocks, 1):
                print(name, "block", index, block, flush=True)
            for index, label in enumerate(("wall_seconds", "user_seconds", "peak_rss_kib")):
                ratios = [candidate[index] / baseline[index] for baseline, candidate in blocks]
                estimate, lower, upper = ratio_interval(ratios)
                print(
                    f"{name} {label}: packed/text {estimate:.3f} "
                    f"(95% interval {lower:.3f}–{upper:.3f})",
                    flush=True,
                )


if __name__ == "__main__":
    main()
