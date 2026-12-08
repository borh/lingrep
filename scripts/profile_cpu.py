#!/usr/bin/env python3
"""Profile one `ling` invocation on one pinned core and attribute its CPU time.

Usage: scripts/profile_cpu.py [options] -- LING_ARGUMENTS...

The run is pinned with `taskset`, which also limits `ling` to one worker, so
the throughput is comparable with the per-worker bars in
docs/PERFORMANCE_REQUIREMENTS.md. Timing, hardware counters and sampling are
separate runs: perf sampling perturbs the time it measures. All of them use one
binary, the `profiling` Cargo profile built with frame pointers.
"""
import argparse
import datetime
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

REPO = Path(__file__).resolve().parents[1]
WORKSPACE_CRATES = {"lingrep", "lingrep_core", "lingrep_corpus", "lingrep_cli_common",
                    "lingrep_web", "lingrep_perf"}

# A sample is charged to the phase of the innermost frame owned by a workspace
# module. The first matching prefix wins.
PHASES = (
    ("lingrep_core::fsm::compiler", "compile catalog"),
    ("lingrep_core::fsm::policy", "publication policy"),
    ("lingrep_core::fsm", "match"),
    ("lingrep_core::token_match", "token access"),
    ("lingrep_core::analysis", "analyze text"),
    ("lingrep_core::execution", "execution"),
    ("lingrep_corpus", "read corpus"),
    ("lingrep::commands::summarize", "summarize"),
    ("lingrep::window_summary", "summarize"),
    ("lingrep", "cli"),
    ("lingrep_cli_common", "cli"),
)
# Crates whose frames carry no information about which work a thread is doing.
RUNTIME_CRATES = {"core", "alloc", "std", "rayon_core", "crossbeam_epoch", "crossbeam_deque",
                  "crossbeam_utils", "crossbeam_channel"}
# Libraries named by the leaf symbol when it is not a Rust path.
C_LIBRARIES = (("ZSTD_", "zstd"), ("HUF_", "zstd"), ("FSE_", "zstd"), ("ts_", "tree-sitter"),
               ("blake3_", "blake3"), ("_rjem_", "jemalloc"), ("je_", "jemalloc"))
# Process and thread entry points; glibc may report its internal aliases.
ROOT_FRAME = re.compile(r"^(_start|_dl_start_user|__libc_start_(call_)?main|start_thread|"
                        r"thread_start|(__GI_)?_*clone3?)$")
# Fields of ling's output that differ between identical runs.
VOLATILE_OUTPUT = (
    (re.compile(rb"completed in [0-9]+ ms"), b"completed in <ms> ms"),
    (re.compile(rb'"run_id":"[0-9a-f]+"'), b'"run_id":"<id>"'),
    (re.compile(rb'"elapsed_millis":[0-9]+'), b'"elapsed_millis":0'),
)
STAT_EVENTS = ("cycles:u", "instructions:u", "branches:u", "branch-misses:u",
               "cache-references:u", "cache-misses:u", "L1-dcache-loads:u",
               "L1-dcache-load-misses:u")
SAMPLE_EVENT = "cpu-clock:u"


def parse_perf_script(text):
    """Return samples from `perf script -F tid,period,ip,sym,dso` output.

    Each sample is (period, frames); frames run from the leaf to the root and
    are (symbol, dso) pairs.
    """
    samples = []
    for block in re.split(r"\n\s*\n", text.strip()):
        lines = block.splitlines()
        if not lines:
            continue
        header = lines[0].split()
        if len(header) < 2 or not header[1].isdigit():
            continue
        frames = []
        for line in lines[1:]:
            match = re.match(r"\s*[0-9a-f]+\s+(.*?)\s+\(([^()]*)\)\s*$", line)
            if match:
                frames.append((match.group(1), match.group(2)))
        samples.append((int(header[1]), frames))
    return samples


def strip_turbofish(symbol):
    """Remove `::<...>` generic arguments, which make one function many symbols."""
    out, depth, i = [], 0, 0
    while i < len(symbol):
        if depth == 0 and symbol.startswith("::<", i):
            depth, i = 1, i + 3
            continue
        if depth:
            depth += {"<": 1, ">": -1}.get(symbol[i], 0)
        else:
            out.append(symbol[i])
        i += 1
    return "".join(out)


def owner_module(symbol):
    """The workspace module that defines `symbol`, or None.

    A workspace type appearing only as a generic argument, as in
    `Vec<lingrep_core::Match>::push`, does not make the frame workspace code.
    """
    symbol = strip_turbofish(symbol)
    head = re.match(r"<?([A-Za-z_][\w:]*)", symbol)
    path = head.group(1) if head else ""
    if path.split("::")[0] not in WORKSPACE_CRATES:
        trait = re.search(r" as ((?:%s)::[\w:]*)>::" % "|".join(WORKSPACE_CRATES), symbol)
        if not trait:
            return None
        path = trait.group(1)
    segments = [s for s in path.split("::") if s]
    modules = []
    for segment in segments:
        if segment[0].isupper():
            return "::".join(modules)
        modules.append(segment)
    return "::".join(modules[:-1] or modules)


def foreign_module(symbol):
    """The module path of a Rust symbol outside the workspace and runtime crates, or None."""
    head = re.match(r"<?([A-Za-z_][\w:]*)", strip_turbofish(symbol))
    if not head or "::" not in head.group(1):
        return None
    segments = head.group(1).split("::")
    if segments[0] in RUNTIME_CRATES | WORKSPACE_CRATES:
        return None
    modules = []
    for segment in segments:
        if not segment or segment[0].isupper():
            return "::".join(modules)
        modules.append(segment)
    return "::".join(modules[:-1] or modules)


def phase_of(module):
    for prefix, phase in PHASES:
        if module == prefix or module.startswith(prefix + "::"):
            return phase
    return "other workspace"


def library_of(symbol, dso):
    for prefix, name in C_LIBRARIES:
        if symbol.startswith(prefix):
            return name
    head = re.match(r"<?([A-Za-z_]\w*)::", strip_turbofish(symbol))
    if head:
        return head.group(1)
    if symbol.startswith(("__mem", "mem", "__strlen", "str")):
        return "libc"
    return os.path.basename(dso) if dso else "[unknown]"


def attribute(frames):
    """Return (phase, module) for one sample, from its innermost workspace frame."""
    if not frames:
        return "no call chain", None
    for symbol, _ in frames:
        module = owner_module(symbol)
        if module:
            return phase_of(module), module
    # Work that a thread pool runs as a job has no workspace frame on its stack;
    # name it by its innermost library module, such as `rayon::slice::sort`.
    for symbol, _ in frames:
        module = foreign_module(symbol)
        if module:
            return f"{module} (no workspace frame)", None
    names = " ".join(symbol for symbol, _ in frames)
    if "rayon_core::" in names or "crossbeam" in names:
        return "scheduler (no workspace frame)", None
    if any(symbol.startswith("_dl_") or "ld-linux" in dso for symbol, dso in frames):
        return "dynamic loader", None
    return "other (no workspace frame)", None


def is_truncated(frames):
    """A stack that never reaches a process or thread entry point was cut short."""
    return not frames or not ROOT_FRAME.match(frames[-1][0])


def summarize_samples(samples, top=25):
    """Aggregate period-weighted shares per phase, module, library and function."""
    total = sum(period for period, _ in samples) or 1
    count = len(samples)
    tables = {name: {} for name in ("phase", "module", "library", "self", "inclusive")}

    def add(table, key, period):
        weight, hits = tables[table].get(key, (0, 0))
        tables[table][key] = (weight + period, hits + 1)

    truncated = unknown = chainless = 0
    folded = {}
    for period, frames in samples:
        truncated += is_truncated(frames)
        chainless += not frames
        if not frames or frames[0][0] == "[unknown]":
            unknown += 1
        phase, module = attribute(frames)
        add("phase", phase, period)
        add("module", module or "(none)", period)
        if frames:
            leaf_symbol, leaf_dso = frames[0]
            add("library", library_of(leaf_symbol, leaf_dso), period)
            add("self", strip_turbofish(leaf_symbol), period)
            stack = ";".join(strip_turbofish(symbol) for symbol, _ in reversed(frames))
            folded[stack] = folded.get(stack, 0) + period
        for name in {strip_turbofish(symbol) for symbol, _ in frames if owner_module(symbol)}:
            add("inclusive", name, period)

    def rows(table, limit):
        ordered = sorted(tables[table].items(), key=lambda item: -item[1][0])[:limit]
        return [{"name": name, "percent": 100.0 * weight / total,
                 "samples": hits}
                for name, (weight, hits) in ordered]

    return {
        "samples": count, "period_total": total,
        "truncated_percent": 100.0 * truncated / max(count, 1),
        "chainless_percent": 100.0 * chainless / max(count, 1),
        "unknown_leaf_percent": 100.0 * unknown / max(count, 1),
        "phase": rows("phase", None), "module": rows("module", top),
        "library": rows("library", top), "self": rows("self", top),
        "inclusive": rows("inclusive", top), "folded": folded,
    }


def parse_perf_stat(text):
    """Map event name to its value from `perf stat -x,` output; None when not counted."""
    counters = {}
    for line in text.splitlines():
        fields = line.split(",")
        if len(fields) < 3 or not fields[2]:
            continue
        value = fields[0].strip()
        counters[fields[2]] = float(value) if re.fullmatch(r"[\d.]+", value) else None
    return counters


def derived_counters(counters):
    def ratio(a, b):
        x, y = counters.get(a), counters.get(b)
        return x / y if x is not None and y else None
    return {"instructions per cycle": ratio("instructions:u", "cycles:u"),
            "branch misses per branch": ratio("branch-misses:u", "branches:u"),
            "cache misses per reference": ratio("cache-misses:u", "cache-references:u"),
            "L1d misses per load": ratio("L1-dcache-load-misses:u", "L1-dcache-loads:u")}


def stable_output(output):
    for pattern, replacement in VOLATILE_OUTPUT:
        output = pattern.sub(replacement, output)
    return output


def output_facts(output):
    digest = hashlib.sha256()
    scanned = None
    for line in output:
        digest.update(stable_output(line))
        if b'"tokens_scanned"' not in line:
            continue
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if (isinstance(event, dict) and event.get("schema") == "lingrep.query/v2"
                and event.get("type") == "complete"):
            scanned = event["data"]["counters"]["tokens_scanned"]
    return digest.hexdigest(), scanned


def timed_run(argv, stdout_path):
    with open(stdout_path, "w+b") as stdout:
        start = time.perf_counter()
        process = subprocess.Popen(argv, stdout=stdout, stderr=subprocess.DEVNULL)
        _, status, usage = os.wait4(process.pid, 0)
        wall = time.perf_counter() - start
        process.returncode = os.waitstatus_to_exitcode(status)
        if process.returncode != 0:
            sys.exit(f"command failed with status {process.returncode}: {argv}")
        stdout.seek(0)
        digest, scanned = output_facts(stdout)
    return {"wall_seconds": wall, "user_seconds": usage.ru_utime,
            "system_seconds": usage.ru_stime, "max_rss_kib": usage.ru_maxrss,
            "stdout_sha256": digest, "tokens_scanned": scanned}


def host_description():
    spec = importlib.util.spec_from_file_location("perf_measure", REPO / "scripts/perf_measure.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.host()


def provenance(binary, cpu, ling_args):
    def git(*args):
        return subprocess.run(["git", "-C", str(REPO), *args], capture_output=True,
                              text=True).stdout.strip()
    governor = Path(f"/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_governor")
    return {
        "command": ["ling", *ling_args], "binary": str(binary),
        "binary_sha256": hashlib.sha256(Path(binary).read_bytes()).hexdigest(),
        "git_revision": git("rev-parse", "HEAD"), "git_dirty": bool(git("status", "--porcelain")),
        "cpu": cpu, "governor": governor.read_text().strip() if governor.exists() else None,
        "load_average": os.getloadavg(),
        "perf_event_paranoid": Path("/proc/sys/kernel/perf_event_paranoid").read_text().strip(),
        "host": host_description(),
    }


def build():
    """Build ling with frame pointers, which perf unwinds where its DWARF unwinder fails."""
    environment = dict(os.environ)
    environment["RUSTFLAGS"] = (environment.get("RUSTFLAGS", "") + " -C force-frame-pointers=yes").strip()
    subprocess.run(["cargo", "build", "--profile", "profiling", "-p", "lingrep", "--bin", "ling"],
                   cwd=REPO, check=True, env=environment)
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    return REPO / target / "profiling" / "ling"


def table(rows, header):
    lines = [f"| {header} | Share | Samples |", "|---|---:|---:|"]
    for row in rows:
        name = row["name"] if len(row["name"]) <= 110 else row["name"][:107] + "..."
        name = name.replace("|", "\\|")
        lines.append(f"| `{name}` | {row['percent']:.1f}% | {row['samples']} |")
    return "\n".join(lines)


def render(manifest, timing, counters, profile, warnings):
    walls = [run["wall_seconds"] for run in timing["runs"]]
    lines = [f"# CPU profile: `{' '.join(manifest['command'])}`", "",
             f"Repository revision {manifest['git_revision']}{' (dirty)' if manifest['git_dirty'] else ''}, "
             f"pinned to CPU {manifest['cpu']} (governor {manifest['governor']}). "
             f"Frame pointers: {manifest['frame_pointers']}; they make the run slightly slower "
             "than a release build.", ""]
    if warnings:
        lines += ["## Warnings", ""] + [f"- {w}" for w in warnings] + [""]
    lines += ["## Timing", "",
              f"{len(walls)} runs after one warm-up: wall median {statistics.median(walls):.3f} s "
              f"(min {min(walls):.3f}, max {max(walls):.3f}); max RSS "
              f"{max(r['max_rss_kib'] for r in timing['runs']) / 1024:.0f} MiB."]
    if timing["tokens"] is not None:
        lines.append(f"{timing['tokens']} {timing['token_basis']} tokens: "
                     f"{timing['tokens'] / statistics.median(walls):,.0f} tokens/s (median wall).")
    if counters:
        lines += ["", "## Counters", "", "| Measure | Value |", "|---|---:|"]
        for name, value in counters["derived"].items():
            lines.append(f"| {name} | {'not counted' if value is None else f'{value:.3f}'} |")
    lines += ["", "## Sampled CPU time", "",
              f"{profile['samples']} `{manifest['sample_event']}` samples, weighted by period, unwound with "
              f"`{manifest['call_graph']}`. Stacks that did not reach a thread entry point: "
              f"{profile['truncated_percent']:.1f}%, of which no frames at all: "
              f"{profile['chainless_percent']:.1f}%. Unresolved leaf symbols: "
              f"{profile['unknown_leaf_percent']:.1f}%. Inlined functions are charged to "
              "the function they were inlined into.", "",
              "### By phase (innermost workspace frame)", "", table(profile["phase"], "Phase"), "",
              "### By workspace module (innermost workspace frame)", "", table(profile["module"], "Module"), "",
              "### By leaf library", "", table(profile["library"], "Library"), "",
              "### Self time", "", table(profile["self"], "Function"), "",
              "### Inclusive time of workspace functions", "", table(profile["inclusive"], "Function"), ""]
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--binary", help="profile this ling instead of building the profiling profile")
    parser.add_argument("--cpu", type=int, default=2, help="core to pin every run to")
    parser.add_argument("--runs", type=int, default=5, help="timed runs after one warm-up")
    parser.add_argument("--record-runs", type=int, default=3, help="sampled runs to merge")
    parser.add_argument("--frequency", type=int, default=1999, help="sampling frequency in Hz")
    parser.add_argument("--call-graph", choices=("fp", "dwarf"), default="fp",
                        help="unwind with frame pointers (default; needs the profiling build) or DWARF")
    parser.add_argument("--stack-bytes", type=int, default=65528,
                        help="user stack bytes copied per sample for DWARF unwinding")
    parser.add_argument("--tokens", type=int, help="workload token count; otherwise use JSON query counters when available")
    parser.add_argument("--no-counters", action="store_true")
    parser.add_argument("--out", type=Path, help="output directory; default target/profiles/<time>")
    parser.add_argument("ling_args", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    ling_args = args.ling_args[1:] if args.ling_args[:1] == ["--"] else args.ling_args
    if not ling_args:
        parser.error("give the ling arguments after --")
    if min(args.runs, args.record_runs, args.frequency, args.stack_bytes) < 1:
        parser.error("run counts, sampling frequency, and stack bytes must be positive")
    if args.tokens is not None and args.tokens < 0:
        parser.error("the workload token count cannot be negative")
    for tool in ("perf", "taskset"):
        if not shutil.which(tool):
            sys.exit(f"{tool} is not on PATH; run inside `nix develop`")

    binary = Path(args.binary).resolve() if args.binary else build()
    out = args.out or REPO / "target/profiles" / datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    out.mkdir(parents=True, exist_ok=True)
    pin = ["taskset", "-c", str(args.cpu)]
    argv = [str(binary), *ling_args]
    manifest = provenance(binary, args.cpu, ling_args)
    manifest["frame_pointers"] = True if not args.binary else "unknown (--binary)"
    warnings = []
    if manifest["git_dirty"]:
        warnings.append("the working tree has uncommitted changes")
    if manifest["governor"] not in (None, "performance"):
        warnings.append(f"CPU {args.cpu} uses the `{manifest['governor']}` governor; "
                        "frequency scaling widens the timing spread")

    with tempfile.TemporaryDirectory() as scratch:
        stdout_path = Path(scratch) / "stdout"
        timed_run(pin + argv, stdout_path)
        runs = [timed_run(pin + argv, stdout_path) for _ in range(args.runs)]
    if len({run["stdout_sha256"] for run in runs}) != 1:
        warnings.append("output differed between timed runs")
    scanned_counts = {run["tokens_scanned"] for run in runs}
    scanned = next(iter(scanned_counts)) if len(scanned_counts) == 1 else None
    tokens = args.tokens if args.tokens is not None else scanned
    if tokens is None:
        warnings.append("no consistent token count; pass --tokens or profile a JSON query")
    timing = {"runs": runs, "tokens": tokens,
              "token_basis": "workload" if args.tokens is not None else "scanned"}

    counters = None
    if not args.no_counters:
        stat = subprocess.run(pin + ["perf", "stat", "-x,", "-r", "3", "-e", ",".join(STAT_EVENTS),
                                     "--", *argv], capture_output=True, text=True)
        (out / "perf-stat.csv").write_text(stat.stderr)
        if stat.returncode != 0:
            warnings.append(f"perf stat exited with status {stat.returncode}; see perf-stat.csv")
        values = parse_perf_stat(stat.stderr)
        counters = {"events": values, "derived": derived_counters(values)}

    call_graph = "fp" if args.call_graph == "fp" else f"dwarf,{args.stack_bytes}"
    manifest["call_graph"] = call_graph
    manifest["sample_event"] = SAMPLE_EVENT
    samples = []
    for index in range(args.record_runs):
        data = out / f"perf-{index}.data"
        subprocess.run(pin + ["perf", "record", "-q", "-e", SAMPLE_EVENT, "-F", str(args.frequency),
                              "--call-graph", call_graph, "--user-callchains",
                              "-o", str(data), "--", *argv],
                       check=True, stdout=subprocess.DEVNULL)
        script = subprocess.run(["perf", "script", "-i", str(data), "-F", "tid,period,ip,sym,dso",
                                 "--no-inline"], check=True, capture_output=True, text=True)
        samples += parse_perf_script(script.stdout)
    profile = summarize_samples(samples)
    if profile["truncated_percent"] > 5:
        warnings.append(f"{profile['truncated_percent']:.1f}% of stacks did not reach a thread "
                        "entry point, so their time may be charged to the wrong phase; profile "
                        "the frame-pointer build with --call-graph fp")
    if profile["samples"] < 1000:
        warnings.append(f"only {profile['samples']} samples; raise --record-runs or --frequency")

    folded = out / "stacks.folded"
    folded.write_text("".join(f"{stack} {weight}\n" for stack, weight in
                              sorted(profile.pop("folded").items())))
    if shutil.which("inferno-flamegraph"):
        with open(out / "flamegraph.svg", "wb") as svg:
            subprocess.run(["inferno-flamegraph", str(folded)], stdout=svg, check=True)
    (out / "profile.json").write_text(json.dumps(
        {"manifest": manifest, "timing": timing, "counters": counters, "profile": profile,
         "warnings": warnings}, indent=2) + "\n")
    report = render(manifest, timing, counters, profile, warnings)
    (out / "report.md").write_text(report)
    print(report)
    print(f"\nWrote {out}", file=sys.stderr)


if __name__ == "__main__":
    main()
