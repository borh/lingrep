"""Fetch or verify the checksum-pinned Soranoha workload archives."""

import argparse
import hashlib
import re
import shutil
import tempfile
from pathlib import Path
from urllib.request import urlopen

PIN_FILE = Path(__file__).resolve().with_name("soranoha-archives.sha256")
BASE_URL = "https://soranoha.org/bulk/"


def archive_url(name):
    if not re.fullmatch(r"soranoha-[A-Za-z0-9_-]+\.zip", name):
        raise ValueError(f"invalid Soranoha archive name: {name}")
    if name in {"soranoha-plaintext.zip", "soranoha-tei.zip"}:
        return BASE_URL + name
    group = "ndc" if name.startswith("soranoha-ndc-") else "authors"
    return f"{BASE_URL}{group}/{name}"


def read_pins():
    pins = {}
    for line in PIN_FILE.read_text(encoding="utf-8").splitlines():
        if line and not line.startswith("#"):
            digest, name = line.split()
            archive_url(name)
            if not re.fullmatch("[0-9a-f]{64}", digest) or name in pins:
                raise ValueError(f"invalid SHA-256 entry for {name} in {PIN_FILE}")
            pins[name] = digest
    return pins


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def verify(path, expected, *, label=None):
    actual = sha256(path)
    if actual != expected:
        raise ValueError(f"{label or path}: expected SHA-256 {expected}, got {actual}")


def fetch(name, directory, expected):
    url = archive_url(name)
    directory.mkdir(parents=True, exist_ok=True)
    archive = directory / name
    if archive.is_file() and sha256(archive) == expected:
        return archive

    with tempfile.TemporaryDirectory(prefix=".soranoha-", dir=directory) as temporary:
        partial = Path(temporary) / name
        with urlopen(url, timeout=300) as response, partial.open("wb") as output:
            shutil.copyfileobj(response, output)
        verify(partial, expected, label=url)
        partial.replace(archive)
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    download = actions.add_parser("fetch", help="download and verify named archives")
    download.add_argument("--downloads", type=Path, required=True)
    download.add_argument("archives", nargs="+")
    check = actions.add_parser("verify", help="verify existing files by archive name")
    check.add_argument("archives", type=Path, nargs="+")
    args = parser.parse_args()
    try:
        pins = read_pins()
        for archive in args.archives:
            name = archive if args.action == "fetch" else archive.name
            if name not in pins:
                raise ValueError(f"{name} has no pin in {PIN_FILE.name}")
            if args.action == "fetch":
                archive = fetch(name, args.downloads, pins[name])
            else:
                verify(archive, pins[name])
            print(archive)
    except (OSError, ValueError) as error:
        parser.exit(2, f"{parser.prog}: {error}\n")


if __name__ == "__main__":
    main()
