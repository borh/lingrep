#!/usr/bin/env python3
"""Run one Rust test under RewindVM's schedule explorer."""

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import sysconfig
import tempfile


REPO = Path(__file__).resolve().parents[1]


def cargo_artifacts(args):
    target = ["--lib"] if args.lib else ["--test", args.test]
    command = [
        "cargo", "test", "--locked", "--no-run", "-p", args.package,
        *target, "--message-format=json-render-diagnostics",
    ]
    output = subprocess.check_output(command, cwd=REPO, text=True)
    messages = map(json.loads, output.splitlines())
    executables = [
        artifact
        for artifact in messages
        if artifact["reason"] == "compiler-artifact" and artifact.get("executable")
    ]
    tests = [artifact for artifact in executables if artifact["profile"]["test"]]
    if len(tests) != 1:
        raise ValueError(f"expected one test executable from Cargo, got {len(tests)}")

    test = tests[0]
    binary = Path(test["executable"])
    workdir = Path(test["manifest_path"]).parent
    listing = subprocess.check_output(
        [binary, "--list", "--exact", args.name], cwd=workdir, text=True,
    )
    if f"{args.name}: test" not in listing.splitlines():
        raise ValueError(f"unknown test {args.name!r} in {binary.name}")

    return binary, workdir, executables


def guest_path(root, path):
    destination = root / path.relative_to("/")
    if not destination.parent.resolve().is_relative_to(root):
        raise ValueError(f"guest path traverses a symlink outside the root: {path}")
    return destination


def stage_file(root, source, guest):
    destination = guest_path(root, guest)
    if not destination.exists():
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)


def stage_elf(root, binary, guest):
    stage_file(root, binary, guest)
    result = subprocess.run(
        ["ldd", binary], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    diagnostic = result.stdout.strip()
    if diagnostic in {"statically linked", "not a dynamic executable"}:
        return
    if result.returncode or "=> not found" in diagnostic:
        raise ValueError(f"could not resolve runtime libraries for {binary}: {diagnostic}")
    for line in diagnostic.splitlines():
        for location in line.strip().split(" (", 1)[0].split(" => "):
            if location.startswith("/"):
                library = Path(location)
                stage_file(root, library, library)


def stage_command(root, command, guest):
    binary = shutil.which(command)
    if binary is None:
        raise ValueError(f"{command} is required on PATH")
    stage_elf(root, Path(binary).resolve(), Path(guest))


def stage_python(root):
    binary = Path(sys.executable).resolve()
    stage_elf(root, binary, binary)
    if binary != Path("/bin/python3"):
        (root / "bin/python3").symlink_to(binary)
    stdlib = Path(sysconfig.get_path("stdlib"))
    shutil.copytree(stdlib, guest_path(root, stdlib), symlinks=True)


def stage_fixture(root, source):
    source = Path(os.path.abspath(source))
    destination = guest_path(root, source)
    if destination.exists() or destination.is_symlink():
        raise ValueError(f"fixture overlaps a staged path: {source}")
    if source.is_dir():
        shutil.copytree(source, destination, symlinks=True)
    elif source.is_file():
        stage_file(root, source, source)
    else:
        raise ValueError(f"fixture is missing or is neither a file nor a directory: {source}")


def run(args):
    if sys.platform != "linux" or platform.machine() != "x86_64":
        raise ValueError("RewindVM requires an x86-64 Linux host with KVM")
    rewind = shutil.which("rewind")
    if rewind is None:
        raise ValueError("put RewindVM's rewind command on PATH")

    binary, workdir, executables = cargo_artifacts(args)
    with tempfile.TemporaryDirectory(prefix="lingrep-rewind-") as temporary:
        root = Path(temporary).resolve()
        (root / "tmp").mkdir()
        stage_command(root, "sh", "/bin/sh")
        stage_command(root, "env", "/usr/bin/env")
        for artifact in executables:
            executable = Path(artifact["executable"])
            stage_elf(root, executable, executable)
        if args.python:
            stage_python(root)
        for fixture in args.include:
            stage_fixture(root, fixture)
        guest_path(root, workdir).mkdir(parents=True, exist_ok=True)

        command = [
            rewind, "check", "--root", root, "--cwd", workdir,
            "--env", "PATH=/bin:/usr/bin", "--env", "TMPDIR=/tmp",
            "--property", "exit-zero", "--cores", "2", "--mem", "512",
            "--clock", "exits", "--timeout", "60",
            "--jobs", str(args.jobs), "--schedules", str(args.schedules),
            "--stall-max", args.stall_max,
        ]
        for assignment in args.env:
            command.extend(["--env", assignment])
        command.extend(["--", binary, args.name, "--exact", "--include-ignored"])
        return subprocess.call(command)


def positive_int(value):
    number = int(value)
    if number < 1:
        raise argparse.ArgumentTypeError("expected a positive integer")
    return number


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("-p", "--package", required=True, help="Cargo package name")
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--lib", action="store_true", help="select the library test binary")
    target.add_argument("--test", metavar="TARGET", help="select a Cargo integration test target")
    parser.add_argument("--python", action="store_true", help="stage Python for subprocess fixtures")
    parser.add_argument("--include", metavar="PATH", type=Path, action="append", default=[],
                        help="copy a fixture into the guest at its absolute path (repeatable)")
    parser.add_argument("--env", metavar="KEY=VALUE", action="append", default=[],
                        help="set a guest environment variable (repeatable)")
    parser.add_argument("--schedules", type=positive_int, default=64,
                        help="perturbed schedules to try (default: 64)")
    parser.add_argument("--jobs", type=positive_int, default=2, help="concurrent guests (default: 2)")
    parser.add_argument("--stall-max", default="250ms", help="maximum injected stall (default: 250ms)")
    parser.add_argument("name", help="fully qualified Rust test name")
    args = parser.parse_args()
    try:
        return run(args)
    except subprocess.CalledProcessError as error:
        return error.returncode
    except (OSError, ValueError) as error:
        parser.exit(2, f"{parser.prog}: {error}\n")


if __name__ == "__main__":
    sys.exit(main())
