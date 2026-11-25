#!/usr/bin/env python3

import argparse
import hashlib
import itertools
import json
import shlex
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import zipfile
from pathlib import Path


def fugashi_stream(options):
    from fugashi import GenericTagger

    tagger = GenericTagger(options)
    for line in sys.stdin:
        print(
            json.dumps(
                [word.surface for word in tagger(line.rstrip("\n"))], ensure_ascii=False
            ),
            flush=True,
        )


def read_rows(output, format_name):
    for line in output:
        if format_name == "mecab":
            yield [surface for surface in line.rstrip("\n").split("\t") if surface]
        else:
            record = json.loads(line)
            if format_name == "fugashi":
                yield record
            elif record["type"] == "sentence":
                yield [
                    token["attributes"]["surface"] for token in record["data"]["tokens"]
                ]


def read_archive(archive):
    with zipfile.ZipFile(archive) as source:
        for name in sorted(source.namelist()):
            if name.endswith(".txt"):
                for line in source.read(name).decode("utf-8-sig").splitlines():
                    if text := line.strip():
                        yield text


def encode_record(text, format_name):
    if format_name == "ling":
        return json.dumps({"sentences": [text]}, ensure_ascii=False) + "\n"
    return text + "\n"


def corpus_comparison(command, format_name, input_path, reference):
    with (
        input_path.open() as corpus,
        subprocess.Popen(
            command, stdin=corpus, stdout=subprocess.PIPE, text=True, encoding="utf-8"
        ) as process,
    ):
        rows = read_rows(process.stdout, format_name)
        differences, tokens = [], 0
        for index, (row, expected) in enumerate(itertools.zip_longest(rows, reference)):
            if row is None or expected is None:
                raise ValueError(f"sentence count differs at index {index}")
            tokens += len(row)
            if row != expected:
                differences.append(
                    {"line": index + 1, "vibrato": expected, "analyzer": row}
                )
        if process.wait():
            raise subprocess.CalledProcessError(process.returncode, command)
    return {
        "tokens": tokens,
        "different_lines": len(differences),
        "surface_differences": differences,
    }


def interactive_pass(command, format_name, texts):
    started = time.perf_counter()
    with subprocess.Popen(
        command,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    ) as process:
        watchdog = threading.Timer(60, process.kill)
        watchdog.start()
        try:
            rows = read_rows(process.stdout, format_name)
            elapsed = []
            for index, text in enumerate(texts):
                record = encode_record(text, format_name)
                before_write = time.perf_counter()
                process.stdin.write(record)
                process.stdin.flush()
                next(rows)
                received = time.perf_counter()
                if index == 0:
                    startup = received - started
                else:
                    elapsed.append(received - before_write)
            process.stdin.close()
            process.stdout.read()
            if process.wait():
                raise subprocess.CalledProcessError(process.returncode, command)
        finally:
            watchdog.cancel()
    return startup, elapsed


def throughput_pass(command, input_paths, scratch, timer):
    started = time.perf_counter()
    processes = []
    for index, source in enumerate(input_paths):
        with source.open() as stream:
            receipt = scratch / f"rss-{index}"
            process = subprocess.Popen(
                [timer, "-f", "%M", "-o", str(receipt), *command],
                stdin=stream,
                stdout=subprocess.DEVNULL,
            )
            processes.append((process, receipt))
    codes = [process.wait() for process, _ in processes]
    if any(codes):
        raise ValueError(f"throughput run failed with {codes}: {command}")
    rss_bound = sum(int(path.read_text().strip()) for _, path in processes)
    return {
        "seconds": time.perf_counter() - started,
        "sum_process_peak_rss_kib": rss_bound,
    }


def main():
    parser = argparse.ArgumentParser(
        description="Compare exact surface sequences and measure local tokenizer commands."
    )
    parser.add_argument("archive", type=Path)
    parser.add_argument("--ling", type=Path, required=True)
    parser.add_argument("--mecab", required=True)
    parser.add_argument("--mecab-dict", type=Path, required=True)
    parser.add_argument("--vibrato-dict", type=Path, required=True)
    parser.add_argument("--sudachi-dict", type=Path, required=True)
    parser.add_argument("--gnu-time", required=True)
    parser.add_argument("--stdbuf", default="stdbuf")
    parser.add_argument("--repetitions", type=int, default=3)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.repetitions <= 0:
        parser.error("--repetitions must be positive")

    ling = [
        str(args.ling.resolve()),
        "tokenize",
        "--json",
        "--input-format",
        "jsonl",
        "--progress",
        "never",
        "--profile",
        "text",
        "--normalization",
        "none",
        "--segmentation",
        "input",
    ]
    native = {
        "vibrato": ling + ["--dict-path", str(args.vibrato_dict.resolve())],
        "sudachi-c": ling
        + [
            "--analyzer",
            "sudachi",
            "--sudachi-split",
            "c",
            "--sudachi-dict",
            str(args.sudachi_dict.resolve()),
        ],
    }
    mecab_options = [
        "-r",
        "/dev/null",
        "-d",
        str(args.mecab_dict.resolve()),
        "-b",
        "1048576",
    ]
    mecab = [args.mecab, *mecab_options, "-F", "%m\t", "-U", "%m\t", "-E", "\n"]
    fugashi = [sys.executable, str(Path(__file__).resolve()), "--fugashi-stream"]
    commands = {name: (args, "ling") for name, args in native.items()}
    for configuration, grouping in [("default", []), ("m65535", ["-M", "65535"])]:
        commands[f"mecab-{configuration}"] = (mecab + grouping, "mecab")
        commands[f"fugashi-{configuration}"] = (
            fugashi + [shlex.join(mecab_options + grouping)],
            "fugashi",
        )

    probe = "A" * 80
    texts = list(read_archive(args.archive))
    if not texts:
        raise ValueError("archive has no nonempty text lines")
    warm_texts = [probe, *texts[:: max(1, len(texts) // 128)][:128]]
    results = {"lines": len(texts), "long_unknown_probe": probe, "engines": {}}
    with tempfile.TemporaryDirectory(prefix="ling-tokenizer-") as temporary:
        scratch = Path(temporary)
        corpus = scratch / "input.txt"
        corpus.write_text("\n".join(texts) + "\n", encoding="utf-8")
        jsonl = scratch / "input.jsonl"
        with jsonl.open("w", encoding="utf-8") as output:
            output.writelines(encode_record(text, "ling") for text in texts)
        results["input_sha256"] = hashlib.sha256(corpus.read_bytes()).hexdigest()
        shards = {}
        for format_name, full_input in [("ling", jsonl), ("mecab", corpus)]:
            paths = []
            for index in range(4):
                start = index * len(texts) // 4
                end = (index + 1) * len(texts) // 4
                shard = full_input.with_stem(f"input-{index}")
                with shard.open("w", encoding="utf-8") as output:
                    output.writelines(
                        encode_record(text, format_name) for text in texts[start:end]
                    )
                paths.append(shard)
            shards[format_name] = paths
        reference_command = native["vibrato"] + ["--workers", "1", "-"]
        with (
            jsonl.open() as stream,
            subprocess.Popen(
                reference_command,
                stdin=stream,
                stdout=subprocess.PIPE,
                text=True,
                encoding="utf-8",
            ) as process,
        ):
            reference = list(read_rows(process.stdout, "ling"))
            if process.wait():
                raise subprocess.CalledProcessError(
                    process.returncode, reference_command
                )
        if len(reference) != len(texts):
            raise ValueError(
                f"Vibrato produced {len(reference)} sentences for {len(texts)} lines"
            )
        for name, (command, output_format) in commands.items():
            is_native = output_format == "ling"
            batch_input = jsonl if is_native else corpus
            serial = command + (["--workers", "1", "-"] if is_native else [])
            interactive = (
                command
                + [
                    "--workers",
                    "1",
                    "--batch-sentences",
                    "1",
                    "--batch-raw-bytes",
                    "1",
                    "-",
                ]
                if is_native
                else [args.stdbuf, "-oL", *command]
                if output_format == "mecab"
                else command
            )
            comparison = corpus_comparison(
                serial, output_format, batch_input, reference
            )
            comparison["commands"] = {"batch": serial, "interactive": interactive}
            starts, warm = [], []
            for _ in range(args.repetitions):
                startup, latency = interactive_pass(
                    interactive, output_format, warm_texts
                )
                starts.append(startup)
                warm.extend(latency)
            comparison["startup_seconds"] = starts
            comparison["warm_median_millis"] = 1000 * statistics.median(warm)
            comparison["warm_p95_millis"] = (
                1000 * statistics.quantiles(warm, n=20, method="inclusive")[18]
                if len(warm) > 1
                else comparison["warm_median_millis"]
            )
            probe_output = subprocess.check_output(
                serial, input=encode_record(probe, output_format), encoding="utf-8"
            )
            comparison["probe_token_lengths"] = [
                len(token)
                for token in next(read_rows(probe_output.splitlines(), output_format))
            ]
            comparison["batch"] = {
                "1": [
                    throughput_pass(serial, [batch_input], scratch, args.gnu_time)
                    for _ in range(args.repetitions)
                ],
                "4": [
                    throughput_pass(
                        serial,
                        shards["ling" if is_native else "mecab"],
                        scratch,
                        args.gnu_time,
                    )
                    for _ in range(args.repetitions)
                ],
            }
            results["engines"][name] = comparison
            print(name, comparison["tokens"], comparison["different_lines"], flush=True)
    args.out.write_text(
        json.dumps(results, ensure_ascii=False) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fugashi-stream"]:
        fugashi_stream(sys.argv[2])
    else:
        main()
