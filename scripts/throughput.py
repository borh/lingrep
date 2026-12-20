#!/usr/bin/env python3
"""Report per-worker throughput of tracked catalogs against the performance bars.

Usage: scripts/throughput.py --corpus ARTIFACT [options] [CATALOG...]

Each catalog runs on one pinned core, which also limits `ling` to one worker,
so the result is comparable with the prepared-artifact query row in
docs/PERFORMANCE_REQUIREMENTS.md. Without catalog arguments the sweep covers
every `.lx` file under `patterns/`. A catalog that `ling` rejects for the
corpus, such as a dependency catalog over a morphology artifact, is listed as
skipped.
"""
import argparse
import datetime
import importlib.util
import json
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile

REPO = Path(__file__).resolve().parents[1]
# Prepared-artifact query throughput bars in tokens per second, highest first.
BARS = (("excellent", 6_000_000), ("target", 3_000_000), ("minimum", 1_500_000))

spec = importlib.util.spec_from_file_location("profile_cpu", REPO / "scripts/profile_cpu.py")
profile_cpu = importlib.util.module_from_spec(spec)
spec.loader.exec_module(profile_cpu)


def bar_met(tokens_per_second):
    """The highest bar that `tokens_per_second` exceeds, or `below minimum`."""
    for name, bar in BARS:
        if tokens_per_second > bar:
            return name
    return "below minimum"


def measure(argv, runs, scratch):
    """Median wall seconds and scanned tokens over `runs` after one warm-up, or the failure."""
    stdout_path = Path(scratch) / "stdout"
    probe = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if probe.returncode == 2:
        lines = probe.stderr.decode(errors="replace").strip().splitlines()
        reason = lines[0] if lines else f"exit status {probe.returncode}"
        try:
            reason = json.loads(reason)["data"]["message"]
        except (ValueError, KeyError, TypeError):
            pass
        return {"skipped": reason}
    if probe.returncode:
        sys.exit(f"warm-up failed with status {probe.returncode}: {argv}\n"
                 f"{probe.stderr.decode(errors='replace').strip()}")
    timed = [profile_cpu.timed_run(argv, stdout_path) for _ in range(runs)]
    walls = [run["wall_seconds"] for run in timed]
    scanned = {run["tokens_scanned"] for run in timed}
    return {
        "wall_seconds": statistics.median(walls), "wall_min": min(walls), "wall_max": max(walls),
        "max_rss_kib": max(run["max_rss_kib"] for run in timed),
        "tokens": next(iter(scanned)) if len(scanned) == 1 else None,
        "stable_output": len({run["stdout_sha256"] for run in timed}) == 1,
    }


def render(rows, manifest):
    measured = [row for row in rows if "tokens_per_second" in row]
    lines = [
        f"# Per-worker throughput: `ling {manifest['template']}` over `{manifest['corpus']}`", "",
        f"Revision {manifest['git_revision']}, CPU {manifest['cpu']} "
        f"(governor {manifest['governor']}), {manifest['runs']} runs after one warm-up.", "",
        "| Catalog | Tokens/s | Wall median (min–max) | Max RSS | Bar |",
        "|---|---:|---:|---:|---|",
    ]
    for row in sorted(measured, key=lambda row: row["tokens_per_second"]):
        lines.append(
            f"| `{row['catalog']}` | {row['tokens_per_second']:,.0f} | "
            f"{row['wall_seconds']:.3f} s ({row['wall_min']:.3f}–{row['wall_max']:.3f}) | "
            f"{row['max_rss_kib'] / 1024:.0f} MiB | {row['bar']} |")
    skipped = [row for row in rows if "skipped" in row]
    if skipped:
        lines += ["", "Skipped:", ""]
        lines += [f"- `{row['catalog']}`: {row['skipped']}" for row in skipped]
    unstable = [row["catalog"] for row in measured if not row["stable_output"]]
    if unstable:
        lines += ["", "Output differed between runs: " + ", ".join(f"`{c}`" for c in unstable)]
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--corpus", required=True, type=Path, help="prepared artifact to query")
    parser.add_argument("--binary", help="measure this ling instead of building the release profile")
    parser.add_argument("--template", choices=("summarize", "matches"), default="summarize")
    parser.add_argument("--cpu", type=int, default=2, help="core to pin every run to")
    parser.add_argument("--runs", type=int, default=5, help="timed runs after one warm-up")
    parser.add_argument("--out", type=Path, help="output directory; default target/throughput/<time>")
    parser.add_argument("catalogs", nargs="*", type=Path)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("the run count must be positive")
    if not shutil.which("taskset"):
        sys.exit("taskset is not on PATH; run inside `nix develop`")
    if args.binary:
        binary = Path(args.binary).resolve()
    else:
        subprocess.run(["cargo", "build", "--release", "-p", "lingrep", "--bin", "ling"],
                       cwd=REPO, check=True)
        binary = REPO / "target/release/ling"
    catalogs = args.catalogs or sorted((REPO / "patterns").rglob("*.lx"))
    manifest = profile_cpu.provenance(binary, args.cpu, [args.template])
    manifest.update(template=args.template, corpus=str(args.corpus), runs=args.runs)
    tail = ["--limit", "all"] if args.template == "matches" else []
    rows = []
    with tempfile.TemporaryDirectory() as scratch:
        for catalog in catalogs:
            argv = ["taskset", "-c", str(args.cpu), str(binary), "--json", args.template,
                    "--patterns", str(catalog), "--corpus", str(args.corpus), *tail]
            try:
                name = str(catalog.resolve().relative_to(REPO))
            except ValueError:
                name = str(catalog)
            row = {"catalog": name, **measure(argv, args.runs, scratch)}
            if row.get("tokens"):
                row["tokens_per_second"] = row["tokens"] / row["wall_seconds"]
                row["bar"] = bar_met(row["tokens_per_second"])
            elif "skipped" not in row:
                row["skipped"] = "no consistent `tokens_scanned` in the completion record"
            rows.append(row)
            print(f"{name}: {row.get('tokens_per_second', row.get('skipped'))}", file=sys.stderr)
    out = args.out or REPO / "target/throughput" / datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    out.mkdir(parents=True, exist_ok=True)
    (out / "throughput.json").write_text(json.dumps({"manifest": manifest, "rows": rows}, indent=2) + "\n")
    report = render(rows, manifest)
    (out / "report.md").write_text(report)
    print(report)
    print(f"Wrote {out}", file=sys.stderr)


if __name__ == "__main__":
    main()
