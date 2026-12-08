#!/usr/bin/env python3
import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath


PRIVATE_ROOTS = (
    "data/local-corpora/",
    "data-archive/",
    "lingrep-core/cache/",
    "markdown-corpus/",
    "sample-markdown-corpus/",
)
FIXTURE_ARCHIVE = "lingrep/tests/fixtures/markdown-0.8.1.zip"
LEGACY_SMOKE = ("data-archive/test-corpus.jsonl", "ae9f939f513fadf5b6748f1f3b85bd5ae6ac429a")
DURABILITY_COMPONENTS = re.compile(
    r"lingrep-corpus/tests/fixtures/durability/g[123]-a1/"
    r"(?:manifest\.json|locations\.v1|postings\.v1|provenance\.sqlite|tokens\.v1\.zst)"
)
NUMBERED_MARKDOWN = re.compile(rb"[0-9]{5}\.(?:md|quality\.json)(?:\..*)?")
CORPUS_COMPONENTS = {
    "locations.v1", "postings.v1", "provenance.sqlite", "tokens.v1.zst", "enhanced.v1.zst",
}
ARTIFACT_SUFFIXES = (".lingcorpus", ".lingmatches", ".lingtable", ".reading")
CORPUS_TEXT_SUFFIXES = (".conllu", ".jsonl", ".tei")
BCCWJ_DIRECTORIES = {"c-xml", "m-xml", "core_nt"}
BCCWJ_METADATA = {"joined_info.txt", "copyright_annotation.txt", "bccwj-ndc.txt"}
RESEARCH_GENRES = {"科学技術論文", "人文社会学論文"}


def git(*args):
    return subprocess.check_output(["git", *args])


def protected_path(path):
    lower = path.lower()
    parts = PurePosixPath(lower).parts
    name = parts[-1]
    if DURABILITY_COMPONENTS.fullmatch(path):
        return False
    return (
        any(lower == root.rstrip("/") or lower.startswith(root) for root in PRIVATE_ROOTS)
        or any(part.startswith("bccwj") and part.endswith((".zip", ".txt", ".xml", ".tsv",
                                                            ".csv", ".jsonl", ".zst"))
               for part in parts)
        or bool(set(parts) & BCCWJ_DIRECTORIES)
        or name in BCCWJ_METADATA | CORPUS_COMPONENTS
        or ".provenance.sqlite" in name
        or any(part.endswith(ARTIFACT_SUFFIXES) or ".lingcorpus.staging-" in part
               or ".lingcorpus.stagelock-" in part for part in parts)
        or bool(NUMBERED_MARKDOWN.fullmatch(os.fsencode(name)))
        or (name.endswith(".zip") and path != FIXTURE_ARCHIVE)
        or (name.endswith(CORPUS_TEXT_SUFFIXES) and "tests" not in parts)
    )


def research_jsonl(oid):
    with subprocess.Popen(["git", "cat-file", "blob", oid], stdout=subprocess.PIPE) as process:
        row = process.stdout.readline(1 << 20)
        process.stdout.close()
    try:
        record = json.loads(row)
    except (UnicodeError, ValueError):
        return False
    if not isinstance(record, dict) or not {"title", "sentences", "genre"} <= record.keys():
        return False
    genre = record["genre"]
    return isinstance(genre, list) and bool(genre) and isinstance(genre[0], str) and (
        genre[0] in RESEARCH_GENRES
    )


def index_entries():
    for entry in git("ls-files", "--stage", "-z").split(b"\0"):
        if entry:
            metadata, path = entry.split(b"\t", 1)
            mode, oid, _ = metadata.split()
            yield os.fsdecode(path), oid.decode(), mode


def history_entries(*revisions):
    columns = iter(git("log", "--format=", "--root", "--diff-merges=separate",
                       "--diff-filter=AMT", "--raw", "--no-abbrev", "--no-renames",
                       "-z", *revisions, "--").split(b"\0"))
    for metadata in columns:
        if metadata:
            _, mode, _, oid, _ = metadata.split()
            yield os.fsdecode(next(columns)), oid.decode(), mode


def commit(oid):
    resolved = subprocess.run(["git", "rev-parse", "--verify", "--quiet", f"{oid}^{{commit}}"],
                              stdout=subprocess.PIPE, check=False)
    return resolved.stdout.decode().strip()


def push_entries():
    for line in sys.stdin:
        local_ref, local, _, remote = line.split()
        if not local.strip("0"):
            continue
        tip = commit(local)
        if not tip:
            raise SystemExit(f"Corpus guard requires an outgoing commit for {local_ref!r}")
        base = commit(remote)
        yield from history_entries(f"{base}..{tip}" if base else tip)


def local_private_blobs():
    path = Path(os.fsdecode(git("rev-parse", "--git-path", "hooks/corpus-private-blobs").rstrip(b"\n")))
    if path.is_file():
        return set(path.read_text(encoding="ascii").split())
    return set()


def historical_smoke(path, oid, history):
    if (path, oid) != LEGACY_SMOKE:
        return False
    return history or subprocess.run(
        ["git", "diff", "--cached", "--quiet", "--", path], check=False
    ).returncode == 0


def main():
    parser = argparse.ArgumentParser(description="Reject local corpus data in the index or a push.")
    operation = parser.add_mutually_exclusive_group()
    operation.add_argument("--push", action="store_true")
    operation.add_argument("--history", action="store_true")
    args = parser.parse_args()
    if args.push:
        entries = push_entries()
    elif args.history:
        entries = history_entries("--all")
    else:
        entries = index_entries()
    rejected = set()
    checked_jsonl = {}
    private_blobs = local_private_blobs()
    for path, oid, mode in entries:
        if historical_smoke(path, oid, args.push or args.history):
            continue
        if oid in private_blobs or protected_path(path):
            rejected.add(path)
        elif mode.startswith(b"100") and path.lower().endswith((".json", ".jsonl")):
            if oid not in checked_jsonl:
                checked_jsonl[oid] = research_jsonl(oid)
            if checked_jsonl[oid]:
                rejected.add(path)
    for path in sorted(rejected):
        print(f"Private corpus or corpus artifact in Git: {path!r}", file=sys.stderr)
    return bool(rejected)


if __name__ == "__main__":
    sys.exit(main())
